// The destination of the shopping lists in words (docs/SHOPPING_LISTS.md section 6,
// docs/SHOPPING_API.md "Destinations"): what each type is called and asks for, what it can do,
// the sync status of a list, and what a failed test means. Settings → Shopping lists
// (views/settings/shopping-destination.js) and the list page's "Send" menu (shopping-list.js)
// both use it, so the two say the same thing.
//
// The types come from the server (`types` of GET /api/shopping/destination). The words below are
// for the names this page knows; any other name is shown by its title with plain, general words,
// so a type the server gains later works without a change here.

import { el } from '../core/dom.js';
import { icon } from '../core/icons.js';
import { api } from '../core/api.js';
import { relTime, fmtDateTime } from '../core/format.js';
import { say } from './config/controls.js';

/**
 * What the page says about a type. `caps` are what the type is expected to do until the server
 * says (a test, or the saved type's `capabilities`).
 */
const TYPES = {
  none: {
    title: 'Simmer only', icon: 'cart',
    blurb: 'The lists stay in Simmer. Shop from the list page, or copy and print it.',
  },
  home_assistant: {
    title: 'Home Assistant', icon: 'home',
    blurb: 'A to-do list of Home Assistant, such as todo.groceries. Also on kitchen tablets and by voice.',
    address: { label: 'Home Assistant address', placeholder: 'http://homeassistant.local:8123', hint: 'The address you open Home Assistant at, without a path.' },
    secret: { label: 'Long-lived access token', hint: 'Make one in Home Assistant: your profile, Security, “Long-lived access tokens”.' },
    caps: { two_way: true, lists: true, create_lists: false, categories: false, description: true, push_changes: true, whole_list: false },
    remoteWord: 'to-do list',
  },
  caldav: {
    title: 'CalDAV tasks', icon: 'calendar',
    blurb: 'Task lists on a CalDAV server you run: Nextcloud, Radicale, Baïkal. Phones show them in their reminder or task app.',
    address: {
      label: 'Server or calendar address', placeholder: 'https://cloud.example.org/remote.php/dav',
      // one line each (shown as separate lines under the field)
      hint: [
        'Nextcloud: https://cloud.example.org/remote.php/dav',
        'Radicale: https://dav.example.org/ (the address of the server)',
        'Baïkal: https://dav.example.org/dav.php',
      ],
    },
    user: { label: 'User name', hint: 'The account Simmer logs in with.' },
    secret: { label: 'Password or app password', hint: 'An app password, where the server offers one, is better than the account’s own password.' },
    caps: { two_way: true, lists: true, create_lists: true, categories: true, description: true, push_changes: false, whole_list: false },
    remoteWord: 'task list',
  },
  webhook: {
    title: 'Webhook', icon: 'external',
    blurb: 'The whole list as JSON, sent after every change: for n8n, Node-RED or a script of your own.',
    address: { label: 'Address that receives the list', placeholder: 'https://automation.example.org/webhook/simmer', hint: 'Simmer sends a POST to this address after every change of a list.' },
    secret: { label: 'Signing secret', hint: 'Each request is signed with it (X-Simmer-Signature, X-Hub-Signature-256), so the receiver can check it came from Simmer. Without a secret nothing is sent.' },
    caps: { two_way: false, lists: false, create_lists: false, categories: false, description: false, push_changes: false, whole_list: true },
    remoteWord: 'list',
  },
};

/** The words for a type the page does not know. */
function generic(name, title) {
  return {
    title: title || name, icon: 'external', generic: true,
    blurb: 'Another list app this server can keep the lists in sync with.',
    address: { label: 'Address', placeholder: 'https://lists.example.org', hint: 'The address of the other app.' },
    user: { label: 'User name', hint: 'Only if the other app asks for one.' },
    secret: { label: 'Secret', hint: 'A token, password or key, if the other app asks for one.' },
    caps: null,
    remoteWord: 'list',
  };
}

/**
 * What the page says about a type.
 * @param {string} name the type's name (`none`, `home_assistant`, ...)
 * @param {string} [title] the server's title, used for a name the page does not know
 */
export function typeInfo(name, title) {
  const t = TYPES[name];
  return t ? { name, ...t } : { name, ...generic(name, title) };
}

/** The title of a type, for people: the page's own for the names it knows, else the server's. */
export const typeTitle = (name, title) => typeInfo(name, title).title;

/** The capabilities as tags, in plain words (`kind` picks the colour: `yes` or `no`). */
export function capTags(caps) {
  if (!caps) return [];
  const tags = [];
  tags.push(caps.two_way ? { text: 'Two-way', kind: 'yes' } : { text: 'Sends only', kind: 'no' });
  if (caps.create_lists) tags.push({ text: 'Makes lists', kind: 'yes' });
  if (caps.categories) tags.push({ text: 'Aisles as categories', kind: 'yes' });
  if (caps.description) tags.push({ text: 'Notes', kind: 'yes' });
  if (caps.push_changes) tags.push({ text: 'Live updates', kind: 'yes' });
  return tags;
}

/** The tags of a type, as small elements. */
export const tagRow = (caps) => {
  const tags = capTags(caps);
  return tags.length ? el('span', { class: 'dest-tags' }, tags.map((t) => el('span', { class: ['dest-tag', 'is-' + t.kind] }, t.text))) : null;
};

/** A time as "4 min ago", with the full date and time on hover. */
export function timeAgo(iso) {
  const text = relTime(iso);
  if (!text) return null;
  return el('time', { datetime: String(iso), title: fmtDateTime(iso) }, text);
}

/** The sync status of a list in a few words, and its kind for the tag. */
export function statusWords(status) {
  if (status === 'ok') return { kind: 'ok', text: 'In sync' };
  if (status === 'pending') return { kind: 'pending', text: 'Waiting to sync' };
  if (status === 'error') return { kind: 'error', text: 'Sync failed' };
  return { kind: 'none', text: 'Not synced' };
}

/** The status as a tag (`.shop-sync is-ok|is-pending|is-error`). */
export function statusTag(status) {
  const w = statusWords(status);
  return el('span', { class: ['shop-sync', 'is-' + w.kind] }, icon(w.kind === 'ok' ? 'check' : w.kind === 'pending' ? 'refresh' : w.kind === 'error' ? 'warning' : 'minus', { class: 'icon-sm' }), w.text);
}

/**
 * The lines under a status: when it last sent and read, why it failed and when it tries again.
 * @param {{ status: string, last_push_at?: string|null, last_pull_at?: string|null, last_sync_at?: string|null, last_error?: string|null, retry_at?: string|null }} d
 * @returns {HTMLElement[]}
 */
export function statusLines(d) {
  const out = [];
  const line = (...kids) => el('span', { class: 'dest-status-line' }, ...kids);
  if (d.last_push_at !== undefined || d.last_pull_at !== undefined) {
    if (d.last_push_at) out.push(line('Sent ', timeAgo(d.last_push_at)));
    if (d.last_pull_at) out.push(line('Read ', timeAgo(d.last_pull_at)));
  } else if (d.last_sync_at) {
    out.push(line('Last synced ', timeAgo(d.last_sync_at)));
  }
  if (d.status === 'error' && d.last_error) out.push(el('span', { class: 'dest-status-line dest-error' }, say(d.last_error)));
  if (d.status !== 'ok' && d.retry_at) {
    // a time ahead reads "in 40 s"; one gone by means the server is about to try
    const ahead = relTime(d.retry_at).startsWith('in ');
    out.push(ahead ? line('Next try ', timeAgo(d.retry_at)) : line('Next try soon'));
  }
  return out;
}

/**
 * What a failed test means, by its `kind` (src/shopping_sync/mod.rs ErrorKind), in a title and
 * one sentence of what to do. An unknown kind gets general words.
 */
export function testFailure(kind) {
  switch (kind) {
    case 'unreachable': return { title: 'No answer from that address', text: 'Check the address, and that this server can reach it on the network.' };
    case 'refused': return { title: 'The connection was refused', text: 'The address answered but did not let Simmer in. Check the secret, and that its account may use the lists.' };
    case 'remote': return { title: 'The other app had a problem', text: 'It answered with an error. Try again later, or look at its own logs.' };
    case 'settings': return { title: 'Something is missing', text: 'Fill in what the message names, then test again.' };
    case 'unsupported': return { title: 'This type cannot do that', text: 'The settings are not wrong; this kind of destination does not offer it.' };
    default: return { title: 'The test failed', text: 'Check the settings above and test again.' };
  }
}

/**
 * The destination of a list for its users: which app and list, the status and its lines.
 * `d` is the list's `destination` object.
 */
export function destinationName(d) {
  const kind = typeTitle(d.type);
  return d.remote_name ? `${d.remote_name} (${kind})` : kind;
}

/**
 * The head of the list page's "Send" menu (`.shop-dest`): where the list is kept in sync, its
 * status and the lines under it. For users: nothing here sets anything up.
 * @param {object} d the list's `destination` object
 */
export function destinationHeader(d) {
  return el('div', { class: 'shop-dest' },
    el('strong', {}, `Kept in sync with ${destinationName(d)}`),
    statusTag(d.status),
    statusLines(d));
}

/**
 * Ask the server to sync a list now (POST /api/shopping/lists/{list}/sync), waiting up to
 * `wait` seconds. Resolves to `{ done, destination }`.
 */
export const syncList = (listId, wait = 10) => api(`/api/shopping/lists/${encodeURIComponent(listId)}/sync?wait=${wait}`, { method: 'POST' });

/** What the page says after a sync it asked for. */
export function syncResultText(r) {
  const d = (r && r.destination) || {};
  if (r && r.done === false) return 'Still syncing. The status changes when it is done.';
  if (d.status === 'error') return 'The sync failed. The reason is shown with the list.';
  return 'Synced.';
}
