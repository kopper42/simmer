// Ask: the old askBox in a sheet (right drawer on desktop, bottom sheet on phones). Opened from the
// recipe page with openAsk(recipe), a small chat about that recipe, and from the home screen with
// openAsk(), a chat about cooking in general and about using the app (POST /api/ask: the model sees a
// guide to the app, src/app_help.md, but no recipe and not the
// collection). The history sent with each question follows the server's limits (trimHistory), answers go through
// core/markdown.js setMarkdown() (the only HTML sink), and a visible note says AI answers need
// checking. Asking needs a login, as before: logged out, sending goes to the login page.
// The conversation is kept while the page lives, so closing and reopening the panel keeps it: the
// one of the recipe last asked about, and the general one beside it.
// Under each answer about a recipe, a quiet "Make this a variation" opens the Variation sheet
// (views/recipe-variation.js) with the question as the request and the answer as the plan, where
// the visitor may make variations.
// The Substitute button on an ingredient row opens openAsk(recipe, { about: ingredient }): the same
// panel, with a pill naming the ingredient above the question box, the question "What can I use
// instead of 240 ml buttermilk here?" filled in (not sent), and chips that add a wish to it
// ("Dairy free"). Clearing the pill empties the question and drops the chips. A conversation
// already open for the recipe is kept; the question becomes its next draft.

import { el, setKids } from '../core/dom.js';
import { icon } from '../core/icons.js';
import { api } from '../core/api.js';
import { whenEta } from '../core/eta.js';
import { setMarkdown } from '../core/markdown.js';
import { sheet, button, setBusy, errorBanner, spinner } from '../core/ui.js';
import { qtyText } from '../core/format.js';
import { swapName } from '../core/render.js';
import { openVariation, variationsOffered } from './recipe-variation.js';

// the recipe page names the Substitute buttons without loading this module
export { swapName };

// Server limits for Q&A history (LLM_MAX_HISTORY_TURNS / LLM_MAX_HISTORY_CHARS defaults).
export const ASK_MAX_TURNS = 8;
export const ASK_MAX_HISTORY_CHARS = 16000;

/**
 * Trim a history in place to the server's limits: at most ASK_MAX_TURNS
 * turns, at most ASK_MAX_HISTORY_CHARS characters, and it must start with a user turn.
 * @param {Array<{ role: 'user'|'assistant', content: string }>} history
 */
export function trimHistory(history) {
  while (history.length > ASK_MAX_TURNS) history.shift();
  while (history.length && history.reduce((n, t) => n + t.content.length, 0) > ASK_MAX_HISTORY_CHARS) history.shift();
  // the history must start with a user turn
  while (history.length && history[0].role !== 'user') history.shift();
}

const fresh = (id) => ({ id, history: [], messages: [], draft: '' });
/** The conversation of the recipe last asked about: `{ id, history, messages, draft }`. */
let convo = null;
/** The general conversation (no recipe); kept apart, so asking about a recipe does not drop it. */
const general = fresh(null);
function conversation(r) {
  if (!r) return general;
  if (!convo || convo.id !== r.id) convo = fresh(r.id);
  return convo;
}

/** The words that differ between the two panels. */
const TEXT = {
  recipe: {
    title: 'Ask about this recipe',
    lead: 'Ask anything about this recipe: swaps, timings, how to tell when it is done.',
    scope: 'The answers are about this recipe only.',
    placeholder: 'e.g. Can I swap spaghetti for linguine?',
  },
  general: {
    title: 'Ask a question',
    lead: 'Ask anything about cooking (techniques, swaps, timings, converting amounts) or about using Simmer.',
    scope: 'It does not see your recipes. To ask about one, open it and choose Ask there.',
    placeholder: 'e.g. How do I keep rice from sticking?',
  },
};

/**
 * The chips under a substitute question: the label shown, and the words added to the question.
 * "Use what I have" leaves the question open after "I have: " for the list.
 */
export const SWAP_CHIPS = [
  { label: 'I have none', phrase: 'I have none.' },
  { label: 'Dairy free', phrase: 'It must be dairy free.' },
  { label: 'Vegan', phrase: 'It must be vegan.' },
  { label: 'Lower fat', phrase: 'I would like it lower in fat.' },
  { label: 'Gluten free', phrase: 'It must be gluten free.' },
  { label: 'Use what I have', phrase: 'I have: ', open: true },
];

/**
 * The question a Substitute button starts with: "What can I use instead of 240 ml buttermilk
 * here?", without the amount when the row has none.
 * @param {object} i an ingredient from the API
 * @returns {string}
 */
export function swapQuestion(i) {
  const amount = i.quantity ? qtyText(i.quantity, i.unit) + ' ' : '';
  return `What can I use instead of ${amount}${swapName(i)} here?`;
}

/**
 * Open the Ask panel: about a recipe (the detail object from GET /api/recipes/{id}), or, without
 * one, about cooking in general. With `about` (an ingredient of that recipe, from its Substitute
 * button) the question is filled in as "What can I use instead of …?" with a pill naming the
 * ingredient and chips that refine it; nothing is sent until the visitor presses Ask.
 * @param {object} [recipe]
 * @param {{ about?: object|null }} [opts]
 * @returns {ReturnType<typeof sheet>} the sheet controller
 */
export function openAsk(recipe, { about = null } = {}) {
  const c = conversation(recipe);
  // a substitute question is the next draft; the conversation so far stays
  if (recipe && about) c.draft = swapQuestion(about);
  const t = recipe ? TEXT.recipe : TEXT.general;
  const url = recipe ? '/api/recipes/' + encodeURIComponent(recipe.id) + '/ask' : '/api/ask';
  const chat = el('div', { class: 'chat', role: 'log', 'aria-label': 'Conversation', 'aria-live': 'polite' });
  const empty = el('div', { class: 'ask-empty' },
    el('div', { class: 'empty-icon' }, icon('chat')),
    el('p', {}, t.lead),
    el('p', { class: 'muted small' }, t.scope));
  const err = el('div', { class: 'ask-error' });
  const q = el('input', {
    type: 'text', class: 'input', name: 'question', maxlength: '2000', autocomplete: 'off',
    placeholder: t.placeholder, 'aria-label': 'Your question',
  });
  q.value = c.draft;
  q.addEventListener('input', () => { c.draft = q.value; });
  const go = button({ label: 'Ask', icon: 'ask', variant: 'primary', type: 'submit' });
  const form = el('form', { class: 'ask-form' }, q, go);
  // the substitute pill and its chips, in the draft area above the question box
  const swap = recipe && about ? swapContext(about, q, c) : null;

  const scrollDown = () => { chat.scrollTop = chat.scrollHeight; const b = chat.closest('.dialog-body'); if (b) b.scrollTop = b.scrollHeight; };
  // the answer at `i` about this recipe, and the question before it, as a variation request
  const varyFor = (i) => {
    const m = c.messages[i], q = c.messages[i - 1];
    if (!recipe || !variationsOffered() || !m || m.role !== 'assistant' || !q || q.role !== 'user') return null;
    return () => openVariation(recipe, { instruction: q.content, context: m.content });
  };
  const paint = () => {
    setKids(chat, c.messages.map((m, i) => messageNode(m, varyFor(i))));
    empty.hidden = c.messages.length > 0;
  };

  form.addEventListener('submit', async (e) => {
    e.preventDefault();
    const question = q.value.trim();
    if (!question || go.disabled) return;
    setBusy(go, true, 'Asking…');
    setKids(err);
    const mine = messageNode({ role: 'user', content: question });
    const waitText = el('span', {}, 'Thinking (the model may need a minute to load)…');
    const pending = el('div', { class: 'msg msg-assistant' },
      el('div', { class: 'bubble assistant is-pending' }, spinner(), waitText));
    empty.hidden = true;
    chat.append(mine, pending);
    scrollDown();
    try {
      trimHistory(c.history);
      // the estimate is asked for in the same moment, without waiting for it; sent first so that
      // "busy" means another request, not this one. The conversation is a polite live region:
      // the new sentence is read out once
      whenEta('ask', pending, (s) => { waitText.textContent = `Thinking… ${s}`; });
      const res = await api(url, {
        method: 'POST',
        body: { question, history: c.history.slice() },
      });
      const answer = String(res.answer ?? '');
      c.history.push({ role: 'user', content: question }, { role: 'assistant', content: answer });
      trimHistory(c.history);
      c.messages.push({ role: 'user', content: question }, { role: 'assistant', content: answer, model: res.model || null });
      c.draft = '';
      swap?.remove();
      if (!chat.isConnected) return;
      pending.replaceWith(messageNode(c.messages[c.messages.length - 1], varyFor(c.messages.length - 1)));
      q.value = '';
      scrollDown();
    } catch (ex) {
      if (!chat.isConnected) return;
      pending.remove();
      mine.remove();
      empty.hidden = c.messages.length > 0;
      setKids(err, errorBanner(ex));
    } finally {
      setBusy(go, false);
      if (chat.isConnected) q.focus();
    }
  });

  paint();
  const body = el('div', { class: 'ask stack' },
    el('p', { class: 'ask-note small' }, icon('info'), el('span', {}, 'AI answer, check it. The model can be wrong about amounts, times and safety.')),
    empty, chat);
  const ctl = sheet({ title: t.title, class: 'ask-sheet', body, actions: [el('div', { class: 'ask-foot' }, err, swap, form)], initialFocus: q });
  requestAnimationFrame(scrollDown);
  // from a Substitute button the caret waits at the end of the question
  if (swap) caretToEnd(q);
  return ctl;
}

/** Focus a text box with the caret after its last character. */
function caretToEnd(q) {
  q.focus();
  const n = q.value.length;
  q.setSelectionRange(n, n);
}

/**
 * The draft area of a substitute question: a pill (swap icon, the ingredient's name, a clear
 * button) and a row of chips, each adding its phrase to the question in `q`. Clearing empties
 * the question and removes the whole block. Chips are fixed words; nothing goes to the server.
 * @param {object} i the ingredient
 * @param {HTMLInputElement} q the question box
 * @param {{ draft: string }} c the conversation whose draft follows the box
 * @returns {HTMLElement}
 */
function swapContext(i, q, c) {
  const name = swapName(i);
  const set = (v) => { q.value = v; c.draft = v; };
  const box = el('div', { class: 'ask-swap' });
  const clear = el('button', { type: 'button', class: 'ask-pill-clear', 'aria-label': `Clear the question about ${name}`, title: 'Clear' }, icon('close'));
  clear.addEventListener('click', () => { set(''); box.remove(); q.focus(); });
  const chips = SWAP_CHIPS.map((ch) => {
    const b = el('button', { type: 'button', class: 'pill ask-chip' }, ch.label);
    b.addEventListener('click', () => {
      const now = q.value.trimEnd();
      if (!now.endsWith(ch.phrase.trim())) set((now ? now + ' ' : '') + ch.phrase);
      if (ch.open) caretToEnd(q);
    });
    return b;
  });
  box.append(
    el('div', { class: 'ask-pill' }, icon('swap'), el('span', { class: 'ask-pill-text' }, el('span', { class: 'vh' }, 'Substitute: '), name), clear),
    el('div', { class: 'ask-chips', role: 'group', 'aria-label': 'Add to the question' }, chips));
  return box;
}

/**
 * One chat message: the user's question as text, or an answer through the safe Markdown renderer,
 * with "Make this a variation" when `onVary` is given.
 */
function messageNode(m, onVary) {
  if (m.role === 'user') return el('div', { class: 'msg msg-user' }, el('div', { class: 'bubble user' }, m.content));
  return el('div', { class: 'msg msg-assistant' },
    setMarkdown(el('div', { class: 'bubble assistant prose' }), m.content),
    el('div', { class: 'msg-meta xsmall muted' }, 'AI answer' + (m.model ? ' · ' + m.model : '')),
    onVary ? button({ label: 'Make this a variation', icon: 'variation', variant: 'quiet', size: 'sm', class: 'msg-vary', onClick: onVary }) : null);
}
