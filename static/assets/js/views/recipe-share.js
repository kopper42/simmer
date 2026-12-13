// "Share" on the recipe page (More > Share, views/recipe.js): a dialog that sends a snapshot of
// the recipe to someone outside. Simmer usually runs on a home network, so a link to the page
// would lead nowhere; the recipe itself goes instead:
// - "Share" (only where the browser has navigator.share): the phone's share sheet with the recipe
//   as plain text and, when "Include the picture" is ticked, the main picture as a file;
//   with a picture the text is also copied, because many apps then send the picture alone;
// - "Copy as text": the same text to the clipboard (where the clipboard refuses, as on plain http,
//   the text is selected for copying by hand);
// - "Save as PDF": the printed page (views/recipe.js printRecipe) without the code and address of
//   this server ("This recipe on Simmer"); the original's, when the source is a link, stays.
// The text is recipeText(): what the page shows, by weight when the page shows amounts by weight
// (recipe.js passes the recipe as shown). It never names this server. Loaded when first used.

import { el, setKids, uid } from '../core/dom.js';
import { dialog, button, field, textarea, banner, toast } from '../core/ui.js';
import { shownIngredients, ingredientText, segment, metaItems } from '../core/render.js';
import { qtyText } from '../core/format.js';

/** The meta facts that go on the line under the description; author and source end the text. */
const META_LINE = new Set(['servings', 'prep', 'cook', 'total']);

/** The text of nodes as they read on the page, without the words only screen readers hear. */
function shownText(nodes) {
  const box = el('span', {}, nodes);
  for (const n of box.querySelectorAll('.vh')) n.remove();
  return box.textContent;
}

/** A step as one line of text: chips as their words, timers as their duration. */
function stepText(r, item) {
  return (item.segments || []).map((seg) => {
    if (seg.type === 'text') return seg.text || '';
    // a timer reads as its duration ("for 10 minutes"); its name is a label on the page's chip
    if (seg.type === 'timer') return seg.quantity ? qtyText(seg.quantity, seg.unit) : (seg.name || '');
    if (seg.type !== 'ingredient' && seg.type !== 'cookware') return '';
    const ing = seg.type === 'ingredient' ? (r.ingredients || []).find((i) => i && i.index === seg.index) || null : null;
    const node = segment(seg, { key: 'share', ingredient: ing });
    return node ? shownText([node]) : '';
  }).join('').replace(/\s+/g, ' ').trim();
}

/**
 * The recipe as plain text for a message: title, description, the facts (serves, times),
 * ingredients as a "- " list, the method with its section names, steps numbered across sections
 * and notes where they stand, then author and source (the source's whole address when it is a
 * link). Amounts read as on the page (core/render.js), so a recipe by weight (core/weights.js
 * weighedRecipe) shares its weights. Anything absent is left out, headings included. Cookware has
 * no list of its own: it is named in the steps.
 * @param {object} r recipe detail, or the recipe as the page shows it
 * @returns {string}
 */
export function recipeText(r) {
  const clean = (v) => String(v ?? '').trim();
  const blocks = [];
  if (clean(r.title)) blocks.push(clean(r.title));
  if (clean(r.description)) blocks.push(clean(r.description));
  const meta = metaItems(r);
  const facts = meta.filter((m) => META_LINE.has(m.key)).map((m) => m.text);
  if (facts.length) blocks.push(facts.join(' · '));
  const ings = shownIngredients(r.ingredients).map((i) => shownText(ingredientText(i)).replace(/\s+/g, ' ').trim()).filter(Boolean);
  if (ings.length) blocks.push(['Ingredients', ...ings.map((t) => '- ' + t)].join('\n'));
  // the method: a section name sits on the line above its first item; every other item is a block
  const method = [];
  let n = 0;
  for (const sec of r.sections || []) {
    let head = clean(sec.name) || null;
    for (const item of sec.items || []) {
      let line = null;
      if (item.type === 'step') {
        n += 1;
        const t = stepText(r, item);
        line = `${n}. ${t}`;
      } else if (item.type === 'note' && clean(item.text)) {
        line = 'Note: ' + clean(item.text).replace(/\s+/g, ' ');
      }
      if (!line) continue;
      method.push(head ? head + '\n' + line : line);
      head = null;
    }
  }
  if (method.length) blocks.push('Method', ...method);
  const credits = meta.filter((m) => m.key === 'author' || m.key === 'source').map((m) => (m.href ? 'Source: ' + m.href : m.text));
  if (credits.length) blocks.push(credits.join('\n'));
  return blocks.join('\n\n');
}

/** File extensions by picture type (docs/IMAGES.md: the server keeps JPEG, PNG and WebP). */
const EXT = { 'image/jpeg': 'jpg', 'image/png': 'png', 'image/webp': 'webp' };
const TYPE_OF_EXT = { jpg: 'image/jpeg', jpeg: 'image/jpeg', png: 'image/png', webp: 'image/webp' };

/**
 * The recipe's main picture as a File to share, or null when there is none, it cannot be fetched,
 * or this browser cannot share files. The full picture (`url`), not the thumbnail: it is what the
 * person receiving it will look at. Named after the recipe ("garlic-pasta.jpg").
 * @param {object} r recipe detail
 * @returns {Promise<File|null>}
 */
async function pictureFile(r) {
  const ref = r.image;
  if (!ref || !ref.url || typeof navigator.canShare !== 'function' || typeof File !== 'function') return null;
  try {
    const res = await fetch(ref.url);
    if (!res.ok) return null;
    const blob = await res.blob();
    const fromPath = (String(ref.path || ref.url).match(/\.([a-z0-9]+)$/i) || [])[1];
    const type = EXT[blob.type] ? blob.type : TYPE_OF_EXT[String(fromPath || '').toLowerCase()];
    if (!type) return null;
    const base = String(r.slug || r.id || 'recipe').replace(/[^\w.-]+/g, '-') || 'recipe';
    const file = new File([blob], `${base}.${EXT[type]}`, { type });
    return navigator.canShare({ files: [file] }) ? file : null;
  } catch {
    return null;
  }
}

/**
 * Open the share dialog for a recipe.
 * @param {object} r the recipe as the page shows it (by weight when it shows weights)
 * @param {{ print: () => void }} opts `print`: prints the recipe page for sharing (recipe.js)
 * @returns {ReturnType<typeof dialog>}
 */
export function openShare(r, opts) {
  const text = recipeText(r);
  const canShare = typeof navigator.share === 'function';
  const preview = textarea({ readonly: true, rows: 10, spellcheck: 'false', class: 'share-text' }, text);
  const status = el('div', { class: 'share-status' });
  const say = (node) => setKids(status, node);

  // the picture is fetched now, not on the tap: Safari lets navigator.share run only straight from
  // the tap, and a fetch in between loses that. The box appears once the file is ready.
  let file = null;
  const picBox = el('div', { class: 'share-pic', hidden: true });
  const hintId = uid('share-pic');
  const picCheck = el('input', { type: 'checkbox', checked: true, 'aria-describedby': hintId });
  if (canShare && r.image) {
    pictureFile(r).then((f) => {
      if (!f || !picBox.isConnected) return;
      file = f;
      setKids(picBox,
        el('label', { class: 'check' }, picCheck, el('span', {}, 'Include the picture')),
        el('p', { class: 'hint', id: hintId }, 'Some apps send only the picture. The text is copied as well, so you can paste it into the message.'));
      picBox.hidden = false;
    });
  }

  let sharing = false;
  async function share() {
    if (sharing) return;
    sharing = true;
    say(null);
    const data = { title: String(r.title || ''), text };
    // with a picture, many apps (Signal on an iPhone, for one) keep the picture and drop the text:
    // the text goes to the clipboard on the same tap, to paste into the message. Asked for before
    // the share sheet, while the tap still counts, and not waited for; a refusal changes nothing.
    let copied = null;
    if (file && picCheck.checked) {
      data.files = [file];
      try { copied = Promise.resolve(navigator.clipboard.writeText(text)).then(() => true, () => false); } catch { copied = null; }
    }
    try {
      await navigator.share(data);
      if (copied && await copied) toast('The text is copied. Paste it if only the picture arrived.');
      ctl.close();
    } catch (e) {
      // the visitor closed the share sheet: nothing to say
      if (e && e.name === 'AbortError') return;
      say(banner({ kind: 'error', title: 'Could not share', message: 'The browser would not share this recipe. Copy it as text instead.' }));
    } finally {
      sharing = false;
    }
  }

  async function copy() {
    say(null);
    try {
      if (!navigator.clipboard || typeof navigator.clipboard.writeText !== 'function') throw new Error('no clipboard');
      await navigator.clipboard.writeText(text);
    } catch {
      // the clipboard is closed (plain http, or the browser said no): the text, selected, to copy by hand
      preview.focus();
      preview.select();
      say(banner({ kind: 'info', role: 'status', message: 'Copying is not allowed here. The text is selected: copy it yourself (Ctrl+C, or Copy on a phone).' }));
      return;
    }
    toast('Recipe copied.');
    ctl.close();
  }

  const shareBtn = canShare ? button({ label: 'Share', icon: 'share', variant: 'primary', onClick: share }) : null;
  const copyBtn = button({ label: 'Copy as text', icon: 'copy', variant: canShare ? 'default' : 'primary', onClick: copy });
  const pdfBtn = button({ label: 'Save as PDF', icon: 'print', onClick: () => { ctl.close(); opts.print(); } });

  const ctl = dialog({
    title: 'Share this recipe',
    class: 'share-recipe',
    body: el('div', { class: 'stack' },
      field({ label: 'Text to send', control: preview }),
      picBox,
      status,
      el('p', { class: 'hint share-pdf-hint' }, 'Save as PDF opens the print dialog: choose “Save as PDF” as the printer.')),
    actions: [pdfBtn, copyBtn, shareBtn].filter(Boolean),
    initialFocus: shareBtn || copyBtn,
  });
  return ctl;
}
