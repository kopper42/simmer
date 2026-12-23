// The sections of the settings page (views/settings.js), in the order of its menu, and the groups
// the menu shows them in. One section is open at a time, at `#/settings/<id>`.
//
// To add a section: write a module in this folder that exports
//   `async function mount(body, ctx)`
// and add one line here. Nothing else changes. A section that is not built yet is simply not
// listed. `body` is the element to fill, below the section's heading. `ctx` is:
// - `ctx.current()`: false once the section is no longer the open one (another section, another
//   page), so a late answer is dropped;
// - `ctx.shared`: a Map that lives for one visit of the page, across its sections, for sections
//   that read the same answer of the server;
// - `ctx.unsaved(fn)` (optional to use): a section with a form that is saved as a whole gives a
//   function that says whether it holds edits that are not saved. The page asks it before the
//   section is left (another section, another page, Back, closing the tab) and asks the visitor
//   when it answers true. Giving a new function replaces the old one, so a form that is built
//   again after a save calls it again; a section that acts at once never calls it;
// - `ctx.mark(id, text)`: put a short marker on the menu item of section `id` (the text is read
//   out with the item), or take it away with no text.
//
// An entry here has `id` (the address), `group` (one of GROUPS), `label` (the short name in the
// menu), `title` (the heading of the section), `load`, and optionally:
// - `when`: says whether the section is shown to this visitor at all;
// - `marker(ctx)`: asked once when the page is opened, for the marker of this section's menu
//   item before the section itself is opened (a text, or nothing; may be a promise). It gets the
//   same `ctx`. The menu does not wait for it.

import * as state from '../../core/state.js';

// The server's own settings are for administrators: the settings API asks for one whatever the
// access levels say (docs/SETUP_API.md section 7), so with `access.admin = "user"` a user who may
// open this page is not shown sections that would only be refused.
const admin = () => state.isAdmin();
/** The marker of "Video import tools" while a newer yt-dlp is known. */
export const YTDLP_MARK = 'newer version available';
const server = (id) => () => import('./server.js').then((m) => m.section(id));

/** The groups of the menu, in order. A group with no section for this visitor is not shown. */
export const GROUPS = Object.freeze([
  { id: 'people', title: 'People & access' },
  { id: 'ai', title: 'AI' },
  { id: 'lists', title: 'Shopping and meals' },
  { id: 'server', title: 'Server' },
]);

/**
 * @typedef {{ current: () => boolean, shared: Map<string, any>, unsaved: (fn: (() => boolean)|null) => void, mark: (id: string, text?: string|null) => void }} SectionCtx
 */
/** @type {ReadonlyArray<{ id: string, group: string, label: string, title: string, when?: () => boolean, marker?: (ctx: SectionCtx) => string|null|Promise<string|null>, load: () => Promise<{ mount: (body: HTMLElement, ctx: SectionCtx) => Promise<void>|void }> }>} */
export const SECTIONS = Object.freeze([
  { id: 'people', group: 'people', label: 'People', title: 'People', load: () => import('./people.js') },
  { id: 'access', group: 'people', label: 'Who may do what', title: 'Who may do what', when: admin, load: server('access') },
  { id: 'login', group: 'people', label: 'Logging in', title: 'Logging in', when: admin, load: server('login') },
  { id: 'ai', group: 'ai', label: 'AI features', title: 'AI features', when: admin, load: server('ai') },
  { id: 'mcp', group: 'ai', label: 'AI assistants', title: 'AI assistants (MCP)', when: admin, load: server('mcp') },
  // shopping lists: the switch and the unit hint (docs/SHOPPING_LISTS.md section 5)
  { id: 'shopping', group: 'lists', label: 'Shopping lists', title: 'Shopping lists', when: admin, load: server('shopping') },
  // the meal plan: the switch and the first day of the week (docs/MEAL_PLAN.md section 6)
  { id: 'meal-plan', group: 'lists', label: 'Meal plan', title: 'Meal plan', when: admin, load: server('meal_plan') },
  { id: 'reach', group: 'server', label: 'Reaching it', title: 'How this server is reached', when: admin, load: server('reach') },
  { id: 'storage', group: 'server', label: 'Database & store', title: 'Database and recipe store', when: admin, load: server('storage') },
  { id: 'backup', group: 'server', label: 'Backup', title: 'Backup', load: () => import('./backup.js') },
  // deleted recipes, from the recipe repository's history, and restoring them
  { id: 'deleted', group: 'server', label: 'Recently deleted', title: 'Recently deleted recipes', when: admin, load: () => import('./deleted.js') },
  // yt-dlp, the video reader of drafts: its version, checks and updates (docs/VIDEO_TOOLS.md);
  // its menu item says when the last check found a newer release (GET /api/me, no request here)
  { id: 'video-tools', group: 'server', label: 'Video import tools', title: 'Video import tools', when: admin, load: () => import('./video-tools.js'), marker: () => (state.getSession().ytdlpUpdate ? YTDLP_MARK : null) },
  // the server's recent log lines, kept in memory since it started (GET /api/settings/logs)
  { id: 'logs', group: 'server', label: 'Logs', title: 'Server logs', when: admin, load: () => import('./logs.js') },
  // its menu item says when a value of the config file waits for a restart
  { id: 'other', group: 'server', label: 'Other settings', title: 'Other settings', when: admin, load: server('other'), marker: (ctx) => import('./server.js').then((m) => m.restartMarker(ctx)) },
]);
