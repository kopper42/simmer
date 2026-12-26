// The settings as the setup screen (views/setup.js) and the settings page (views/settings/server.js)
// edit them: one model over what the server describes (docs/SETUP_API.md section 4).
//
// The server names every setting by its key in the config file and says, per setting, its kind,
// whether it is a secret, its value, where the value comes from and whether it can be changed.
// Nothing here lists the settings of a group: the groups and their fields come from the API
// (`groups` of GET /api/setup/state and GET /api/settings). What this file adds is what the API
// does not carry: a short label in plain words for the settings the screens show by name, and the
// choices of a setting that takes one of a few words.

/** The access levels (docs/ACCESS.md section 2), as they are offered. */
export const LEVELS = Object.freeze([
  { value: 'anyone', label: 'Anyone' },
  { value: 'user', label: 'People who are logged in' },
  { value: 'admin', label: 'Administrators only' },
  { value: 'off', label: 'Nobody (switched off)' },
]);
export const levelLabel = (v) => (LEVELS.find((l) => l.value === v) || { label: v || 'Not set' }).label;

/** What each preset fills in (docs/ACCESS.md section 3). The API does not carry this table. */
export const PRESETS = Object.freeze({
  kiosk: Object.freeze({ read: 'anyone', add: 'off', modify: 'off', remove: 'off', note: 'off', ai: 'user', admin: 'admin', shopping_read: 'off', shopping_write: 'off', meal_plan_read: 'off', meal_plan_write: 'off' }),
  shared: Object.freeze({ read: 'anyone', add: 'user', modify: 'user', remove: 'user', note: 'user', ai: 'user', admin: 'admin', shopping_read: 'user', shopping_write: 'user', meal_plan_read: 'user', meal_plan_write: 'user' }),
  private: Object.freeze({ read: 'user', add: 'user', modify: 'user', remove: 'user', note: 'user', ai: 'user', admin: 'admin', shopping_read: 'user', shopping_write: 'user', meal_plan_read: 'user', meal_plan_write: 'user' }),
});

const asPreset = { value: '', label: 'As the preset says' };
const level = (...values) => [asPreset, ...LEVELS.filter((l) => values.includes(l.value))];

/**
 * Labels, and choices where a setting takes one of a few words. A setting that is not listed is
 * shown under its key with the server's own description, so a setting the server gains later
 * still appears.
 */
export const SPECS = Object.freeze({
  'server.public_origin': { label: 'Public address', placeholder: 'https://recipes.example.org' },
  'server.cookie_secure': { label: 'Send the login cookie over HTTPS only' },
  'server.trusted_proxies': { label: 'Addresses of the proxy' },
  'server.require_https_login': { label: 'Allow logging in over HTTPS only' },
  'server.allowed_hosts': { label: 'Other host names this server answers to' },
  'server.frame_origins': { label: 'Sites that may show Simmer inside a frame', placeholder: 'https://dashboard.example.org' },
  'access.preset': { label: 'Preset' },
  'access.read': { label: 'Who may read recipes', options: level('anyone', 'user') },
  'access.add': { label: 'Who may add recipes' },
  'access.modify': { label: 'Who may change recipes' },
  'access.remove': { label: 'Who may delete recipes' },
  'access.note': { label: 'Who may add notes' },
  'access.ai': { label: 'Who may use the AI features' },
  'access.admin': { label: 'Who may use the administration features', options: level('user', 'admin', 'off') },
  'access.shopping_read': { label: 'Who may see the shopping lists' },
  'access.shopping_write': { label: 'Who may change the shopping lists' },
  'access.meal_plan_read': { label: 'Who may see the meal plan' },
  'access.meal_plan_write': { label: 'Who may change the meal plan' },
  'database.url': { label: 'PostgreSQL address', placeholder: 'postgres://user:password@host/database' },
  'storage.repo_url': { label: 'Git address', placeholder: 'ssh://git@git.example.org/me/recipes.git' },
  'storage.repo_branch': { label: 'Branch', placeholder: 'main' },
  'storage.ssh_key': { label: 'SSH key file', placeholder: '/data/ssh/id_ed25519' },
  'storage.known_hosts': { label: 'Known-hosts file', placeholder: '/data/ssh/known_hosts' },
  'storage.recipes_subdir': { label: 'Folder of the recipes inside the repository' },
  'storage.author_name': { label: 'Name on the changes the server saves' },
  'storage.author_email': { label: 'Email address on the changes the server saves' },
  'ai.enabled': { label: 'Use AI features' },
  'ai.base_url': { label: 'AI endpoint', placeholder: 'http://ai.example.org:8080/v1' },
  'ai.base_url_fallback': { label: 'Second AI endpoint, used when the first does not answer' },
  'ai.model': { label: 'Model' },
  'ai.vision_model': { label: 'Model for pictures and video' },
  'ai.api_key': { label: 'Key' },
  'ai.draft_reasoning': { label: 'Reasoning for recipe drafts', options: [
    { value: 'default', label: 'As the model is set up' },
    { value: 'off', label: 'Off (enable_thinking: false)' },
    { value: 'low', label: 'Low (reasoning_effort: low)' },
  ] },
  'ai.features.ask': { label: 'Ask: questions about a recipe' },
  'ai.features.smart_scale': { label: 'Smart scaling' },
  'ai.features.drafts': { label: 'Recipe drafts from pasted text, pictures and video' },
  'ai.features.picture_gen': { label: 'Pictures made by AI' },
  'ai.features.shopping': { label: 'Shopping list suggestions: the aisle of a new food' },
  'ai.picture_gen.base_url': { label: 'Picture endpoint', placeholder: 'http://ai.example.org:8081/v1' },
  'ai.picture_gen.model': { label: 'Picture model' },
  'ai.picture_gen.api_key': { label: 'Picture key' },
  'mcp.mode': { label: 'AI assistants (MCP)' },
  'mcp.allowed_origins': { label: 'Web pages that may connect' },
  'mcp.oidc.enabled': { label: 'Let assistants sign in with an OIDC provider' },
  'mcp.oidc.provider': { label: 'Which provider do you use?' },
  'mcp.oidc.issuer': { label: 'Address of the OIDC provider', placeholder: 'https://auth.example.org/' },
  'mcp.oidc.resource': { label: 'Address of /mcp' },
  'mcp.oidc.scope_read': { label: 'Scope for reading', placeholder: 'Example: simmer:read' },
  'mcp.oidc.scope_write': { label: 'Scope for reading and changing', placeholder: 'Example: simmer:write' },
  'mcp.oidc.scopes_advertised': { label: 'Scopes assistants ask for', placeholder: 'Example: simmer:read simmer:write offline_access groups profile' },
  'mcp.oidc.groups_claim': { label: 'Claim with the groups', placeholder: 'Example: groups' },
  'mcp.oidc.group_read': { label: 'Group that may read' },
  'mcp.oidc.group_write': { label: 'Group that may read and change' },
  'mcp.oidc.username_claim': { label: 'Claim with the name for the history', placeholder: 'Example: preferred_username' },
  'mcp.oidc.shared_token': { label: 'Keep the access token working beside sign-in' },
  'mcp.oidc.audience': { label: 'Audiences a token may carry' },
  'mcp.oidc.tls_ca': { label: 'Certificate file of the provider', placeholder: 'Example: /data/ca.pem' },
  'mcp.oidc.require_at_jwt': { label: 'Accept only tokens marked as access tokens (at+jwt)' },
  'auth.ldap.url': { label: 'Directory server', placeholder: 'ldap://ldap.example.org:389' },
  'auth.ldap.name_pattern': { label: 'Name pattern', placeholder: 'uid={name},ou=users,dc=example,dc=org' },
  'auth.ldap.bind_dn': { label: 'Service account' },
  'auth.ldap.bind_password': { label: 'Password of the service account' },
  'auth.ldap.user_base': { label: 'Where to search for people' },
  'auth.ldap.user_filter': { label: 'Search filter a person must match' },
  'auth.ldap.allowed_group': { label: 'Group that may log in' },
  'auth.ldap.allowed_users': { label: 'Names that may log in' },
  'auth.ldap.admin_group': { label: 'Group of the administrators' },
  'auth.admin_users': { label: 'Names of the administrators' },
  'auth.ldap.tls_ca': { label: 'Certificate file of the directory' },
  'auth.recheck_secs': { label: 'Seconds between checks of an open session' },
  'auth.local.enabled': { label: 'Accounts kept on this server' },
  'shopping.enabled': { label: 'Shopping lists' },
  'shopping.offline': { label: 'Use without a connection' },
  'shopping.unit_hint': { label: 'Units on the lists', options: [
    { value: 'off', label: 'As the recipes say' },
    { value: 'metric', label: 'Metric (g, kg, ml, l)' },
    { value: 'us', label: 'US (oz, lb, cups)' },
  ] },
  'meal_plan.enabled': { label: 'Meal plan' },
  'meal_plan.week_start': { label: 'First day of the week', options: [
    { value: 'monday', label: 'Monday' },
    { value: 'sunday', label: 'Sunday' },
    { value: 'saturday', label: 'Saturday' },
  ] },
  'meal_plan.home_today': { label: 'Today\'s meals on Home' },
  'meal_plan.feed_enabled': { label: 'Calendar feed' },
  'meal_plan.feed_past_days': { label: 'Keep past days in the calendar feed for' },
  'drafts.video_ytdlp_check': { label: 'Check for new releases by itself', options: [
    { value: 'off', label: 'Off: only when you press “Check for updates”' },
    { value: 'daily', label: 'Once a day' },
    { value: 'weekly', label: 'Once a week' },
  ] },
  'drafts.video_ytdlp_extra_key': { label: 'Additional key for yt-dlp releases', placeholder: '/data/yt-dlp-extra-key.asc' },
});

/** The label of a setting: plain words where the screens name it, else its key. */
export const labelOf = (key) => (SPECS[key] && SPECS[key].label) || key;

const isList = (d) => d.kind === 'list' || d.kind === 'path_list';
/** A value in the shape the controls hold: text, true/false, or a list of texts. */
function normal(d, v) {
  if (isList(d)) return Array.isArray(v) ? v.map(String) : [];
  if (d.kind === 'boolean') return v === true;
  return v == null ? '' : String(v);
}
const same = (a, b) => (Array.isArray(a) ? Array.isArray(b) && a.length === b.length && a.every((x, i) => x === b[i]) : a === b);
const empty = (v) => (Array.isArray(v) ? v.length === 0 : v === '' || v == null);

/**
 * A model of the settings of one screen.
 * @param {Object<string, { title: string, applies: string, fields: Object<string, object> }>} groups
 *   `groups` of the API.
 * @param {{ phase: 'setup'|'settings', defaults?: Object<string, any> }} opts `defaults` is
 *   `defaults.set` of the setup state: what a new installation gets when nothing is said.
 */
export function createModel(groups, opts) {
  const fields = new Map();     // key -> the server's description, with `group`
  const initial = new Map();    // key -> the value the screen started with
  const values = new Map();     // key -> the value now
  const typed = new Map();      // secret key -> what was typed ('' = nothing)
  const removing = new Set();   // secret keys whose saved value is to be removed
  const controls = new Map();   // key -> { setError, focus }
  const listeners = new Set();
  for (const [group, g] of Object.entries(groups || {})) {
    for (const [key, d] of Object.entries((g && g.fields) || {})) {
      fields.set(key, { ...d, key, group });
      if (d.secret) continue;
      const start = opts.defaults && key in opts.defaults && !d.fixed ? opts.defaults[key] : d.value;
      initial.set(key, normal(d, start));
      values.set(key, normal(d, start));
    }
  }
  const model = {
    phase: opts.phase,
    groups,
    /** The server's description of a setting, or undefined when this server has no such setting. */
    field: (key) => fields.get(key),
    /** The keys of a group, in the server's order. */
    keysOf: (group) => Object.keys((groups[group] && groups[group].fields) || {}),
    /** May the setting be changed on this screen now? */
    canEdit(key) { const d = fields.get(key); return !!d && d.editable === true && d.fixed !== true; },
    get: (key) => values.get(key),
    initial: (key) => initial.get(key),
    /** Is the setting's value something other than empty? For a secret: saved, or typed now. */
    filled(key) {
      const d = fields.get(key);
      if (!d) return false;
      if (d.secret) return !!typed.get(key) || (d.set === true && !removing.has(key));
      return !empty(values.get(key));
    },
    /** Change a value. Settings that cannot be changed keep theirs. `from` is not told. */
    set(key, value, from) {
      const d = fields.get(key);
      if (!d || d.secret || !model.canEdit(key)) return;
      const v = normal(d, value);
      if (same(values.get(key), v)) return;
      values.set(key, v);
      for (const fn of [...listeners]) fn(key, from);
    },
    /** Follow changes: `fn(key, from)`. Returns the function that stops it. */
    onChange(fn) { listeners.add(fn); return () => listeners.delete(fn); },
    secret: (key) => typed.get(key) || '',
    setSecret(key, text) { typed.set(key, text); for (const fn of [...listeners]) fn(key, null); },
    removeSecret(key, yes) { if (yes) removing.add(key); else removing.delete(key); for (const fn of [...listeners]) fn(key, null); },
    /** Forget every secret that was typed (after it was sent, or when the screen is left). */
    clearSecrets() { typed.clear(); removing.clear(); },
    register(key, control) { controls.set(key, control); },
    /**
     * Show a message next to the setting it is about. False when no control of this setting is
     * on the screen, so the caller shows it elsewhere.
     */
    setError(key, message) {
      const c = controls.get(key);
      if (!c || !c.isConnected()) return false;
      c.setError(message);
      if (message) c.focus();
      return true;
    },
    clearErrors() { for (const c of controls.values()) c.setError(null); },
    /**
     * The change to send for `keys`: `{ set, unset, secrets }` (docs/SETUP_API.md section 4).
     * Only what differs from the start is named, and never a setting that cannot be changed.
     * `always` are keys to name even when they did not change (a choice the screen made for the
     * person, such as "AI off").
     */
    change(keys, always = []) {
      const out = { set: {}, unset: [], secrets: {} };
      for (const key of keys) {
        const d = fields.get(key);
        if (!d || !model.canEdit(key)) continue;
        if (d.secret) {
          const text = typed.get(key);
          if (text) out.secrets[key] = text;
          else if (removing.has(key) && d.set) out.secrets[key] = null;
          continue;
        }
        const now = values.get(key);
        if (same(now, initial.get(key)) && !always.includes(key)) continue;
        if (empty(now)) {
          // back to the default: only a value in the config file can be taken out
          if (d.source === 'file') out.unset.push(key);
        } else {
          out.set[key] = d.kind === 'number' ? Number(now) : now;
        }
      }
      return out;
    },
  };
  return model;
}

/** Is there nothing in a change? */
export const emptyChange = (c) => !Object.keys(c.set).length && !c.unset.length && !Object.keys(c.secrets).length;

/** Put several changes together. */
export function mergeChanges(...changes) {
  const out = { set: {}, unset: [], secrets: {} };
  for (const c of changes) {
    Object.assign(out.set, c.set);
    out.unset.push(...c.unset.filter((k) => !out.unset.includes(k)));
    Object.assign(out.secrets, c.secrets);
  }
  out.unset = out.unset.filter((k) => !(k in out.set));
  return out;
}

/**
 * The setting an error of the API is about, among the ones on this screen. The server names it
 * by its key: `setting` when the error is about one setting, `settings` (a list) when it is
 * about several (two settings that do not fit together, or the settings of a change that would
 * lock everybody out). Of several, the first one that `keys` holds is taken; an error about
 * one setting names it whether it is on the screen or not.
 * @param {Error & { data?: any }} e
 * @param {string[]} keys the keys this screen shows
 * @returns {string|null}
 */
export function settingOf(e, keys) {
  const x = (e && e.data && e.data.error) || {};
  if (typeof x.setting === 'string') return x.setting;
  const several = Array.isArray(x.settings) ? x.settings.filter((k) => typeof k === 'string') : [];
  return several.find((k) => keys.includes(k)) || several[0] || null;
}

/**
 * What the server adds to a message in its own, more technical words (`detail` of 422
 * `setup_failed`: what git or the database said), or ''.
 * @param {Error & { data?: any }} e
 * @returns {string}
 */
export function detailOf(e) {
  const x = (e && e.data && e.data.error) || {};
  return typeof x.detail === 'string' ? x.detail.trim() : '';
}
