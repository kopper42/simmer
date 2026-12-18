// "Connect an AI assistant": everything an MCP client needs to reach this server, ready to copy
// (docs/MCP.md "The Connect an AI assistant dialog").
//
// - Everyone the menu shows the item to sees the address and whether assistants may only read
//   (`read-only`) or also change recipes (`read-write`).
// - Administrators (GET /api/mcp/connection `token_admin`) also see the access token, with Copy,
//   and complete set-up for the common clients: the JSON snippet, the Claude Code command line and
//   the mcp-remote bridge. The token lets its holder read and change every recipe, so nobody else
//   is shown it.
// - The token is made here: "Generate a token" when the server has none (POST /api/mcp/token),
//   "Replace token" later (POST /api/mcp/token/replace; the old one stops working at once). A
//   token set in the server's settings is fixed: the dialog says so and offers no button.
// - With sign-in on (OIDC, GET /api/mcp/connection `oidc`, /api/me `mcp.oidc`), everyone first
//   sees "Sign in with your account": the address, the sign-in provider, the mode as an upper
//   limit and, closed until opened, the steps in Home Assistant. The token follows under "With the access token", or one line says that the shared
//   token is switched off on this server (`oidc.shared_token: false`).
import { el, uid } from '../core/dom.js';
import { api } from '../core/api.js';
import * as state from '../core/state.js';
import { button, dialog, confirmDialog, banner, errorBanner, spinner, toast, disclosure, setBusy } from '../core/ui.js';

/** The MCP server address when the server has not told us one: this page's origin plus /mcp. */
const localUrl = () => new URL('/mcp', location.href).href;

/** Copy `text` to the clipboard and say so; a browser that refuses (no permission, http) is told. */
async function copy(text, what) {
  try {
    await navigator.clipboard.writeText(text);
    toast(`${what} copied.`);
  } catch {
    toast(`Could not copy the ${what.toLowerCase()}; select it and copy it yourself.`, { kind: 'error' });
  }
}

/** A read-only value with a Copy button; `secret: true` hides it behind a Show button. */
function valueRow(opts) {
  const code = el('code', { class: ['mcp-value', opts.secret && 'is-hidden'], 'data-label': opts.label }, opts.secret ? '•'.repeat(24) : opts.value);
  const actions = [];
  if (opts.secret) {
    let shown = false;
    const show = button({ label: 'Show', icon: 'eye', size: 'sm', variant: 'quiet', onClick: () => {
      shown = !shown;
      code.textContent = shown ? opts.value : '•'.repeat(24);
      code.classList.toggle('is-hidden', !shown);
      show.querySelector(':scope > span').textContent = shown ? 'Hide' : 'Show';
      show.setAttribute('aria-pressed', String(shown));
    } });
    show.setAttribute('aria-pressed', 'false');
    actions.push(show);
  }
  actions.push(button({ label: `Copy ${opts.label.toLowerCase()}`, icon: 'copy', size: 'sm', variant: 'quiet', onClick: () => copy(opts.value, opts.label) }));
  return el('div', { class: 'mcp-row' }, el('div', { class: 'label' }, opts.label), el('div', { class: 'mcp-value-line' }, code, el('div', { class: 'mcp-actions' }, actions)));
}

/** The JSON a Claude Desktop / Cursor style client takes (docs/MCP.md). */
function configJson(url, token) {
  return JSON.stringify({ mcpServers: { simmer: { url, headers: { Authorization: `Bearer ${token}` } } } }, null, 2);
}

/** The Claude Code command line that adds this server. */
function claudeCodeCommand(url, token) {
  return `claude mcp add --transport http simmer ${url} --header "Authorization: Bearer ${token}"`;
}

/** The JSON for a client without HTTP support: mcp-remote as a bridge (plain http needs --allow-http). */
function bridgeJson(url, token) {
  const args = ['-y', 'mcp-remote', url, ...(url.startsWith('http://') ? ['--allow-http'] : []), '--header', `Authorization: Bearer ${token}`];
  return JSON.stringify({ mcpServers: { simmer: { command: 'npx', args } } }, null, 2);
}

/** One copy-ready set-up: what it is for, the text, and its Copy button. */
function setup(opts) {
  return disclosure({ summary: opts.summary, open: !!opts.open, body: [
    el('p', { class: 'muted small' }, opts.intro),
    el('pre', { class: 'mcp-json', dataset: { setup: opts.id } }, el('code', {}, opts.text)),
    button({ label: opts.copyLabel, icon: 'copy', size: 'sm', onClick: () => copy(opts.text, opts.copied) }),
  ] });
}

/**
 * The steps in Home Assistant, which connects only by signing in: closed until opened, with this
 * server's address filled in (docs/HOME_ASSISTANT.md has the whole set-up).
 * @param {string} url the address of /mcp
 * @param {string|null} host the sign-in provider's host name, when known
 */
function homeAssistantSteps(url, host) {
  const provider = host ? el('strong', {}, host) : 'the sign-in provider';
  return disclosure({ summary: 'Home Assistant', body: [
    el('p', { class: 'muted small' }, 'Home Assistant connects only by signing in.'),
    el('ol', { class: 'mcp-steps', dataset: { setup: 'home-assistant' } },
      el('li', {}, 'In Home Assistant, open Settings, “Devices & services”, “Add integration”, and choose “Model Context Protocol”.'),
      el('li', {}, 'Enter this address: ', el('code', { class: 'mcp-step-url' }, url)),
      el('li', {}, 'Choose “Set up new credentials” and enter the client ID and the client secret. They come from whoever runs ', provider, '.'),
      el('li', {}, 'Sign in at ', host ? el('strong', {}, host) : 'the sign-in provider', ' as the person whose rights the assistant should have, and allow access.')),
    button({ label: 'Copy address', icon: 'copy', size: 'sm', onClick: () => copy(url, 'Server address') }),
    el('p', { class: 'muted small mcp-docs' }, 'The whole set-up, with the sign-in provider’s side, certificates and what to do when it does not work, is in the documentation: docs/HOME_ASSISTANT.md.'),
  ] });
}

const MODE_LINE = Object.freeze({
  'read-only': ['Read-only: ', 'assistants can search and read the recipes here, and cannot change anything.'],
  'read-write': ['Read-write: ', 'assistants can search, read, add, change and delete recipes here.'],
});

/** The mode with sign-in on: the most an assistant may do; the account that signs in may allow less. */
const SIGNIN_MODE_LINE = Object.freeze({
  'read-only': ['At most read-only: ', 'assistants can search and read the recipes here, and cannot change anything. Whether they may read also depends on the account that signs in.'],
  'read-write': ['At most read-write: ', 'what an assistant may do also depends on the account that signs in.'],
});

/** The host name of the sign-in provider's address, or null when it is not one. */
function hostOf(issuer) {
  try { return typeof issuer === 'string' && issuer ? new URL(issuer).host || null : null; } catch { return null; }
}

/**
 * The address of /mcp and the sign-in provider, from the document the server publishes for
 * assistants (RFC 9728, no login needed). Null when it cannot be read; the dialog then shows the
 * address this page was opened with and no provider.
 * @returns {Promise<{ url: string, issuer: string|null }|null>}
 */
async function signInFacts() {
  try {
    const r = await fetch('/.well-known/oauth-protected-resource/mcp', { credentials: 'same-origin', headers: { accept: 'application/json' } });
    if (!r.ok) return null;
    const doc = await r.json();
    if (!doc || typeof doc.resource !== 'string' || !doc.resource) return null;
    const first = Array.isArray(doc.authorization_servers) ? doc.authorization_servers[0] : null;
    return { url: doc.resource, issuer: typeof first === 'string' ? first : null };
  } catch { return null; }
}

/**
 * Open the "Connect an AI assistant" dialog. The address and the mode are shown to everyone; an
 * administrator also gets the token, the set-up texts and the buttons that make or replace it.
 * @returns {ReturnType<typeof dialog>}
 */
export function openMcpDialog() {
  // whoever may use the administration endpoints asks the server; it answers who may see the token
  const ask = state.can('admin');
  const details = el('div', { class: 'mcp-details' });
  const body = [
    el('p', {}, 'AI assistants such as Claude Desktop, Claude Code or Cursor can use the recipes through MCP (Model Context Protocol). Add this server to your assistant with the details below.'),
    details,
    el('p', { class: 'muted small' }, 'Your assistant needs access to the same network or VPN as this server.'),
  ];
  const ctl = dialog({ title: 'Connect an AI assistant', class: 'mcp-dialog', body, actions: [button({ label: 'Done', variant: 'primary', onClick: () => ctl.close() })] });

  /** POST one of the two token endpoints, then show the dialog with the new token. */
  async function newToken(btn, path, busy, done) {
    setBusy(btn, true, busy);
    try {
      const info = await api(path, { method: 'POST', body: {} });
      state.setMcpToken(!!info.token);
      if (!ctl.isOpen()) return;
      render(info);
      toast(done);
      details.querySelector('.mcp-token .btn')?.focus();
    } catch (e) {
      if (!ctl.isOpen()) return;
      // 409: someone else made a token meanwhile, or it is fixed after all: show what is true now
      let info = null;
      if (e.status === 409) { try { info = await api('/api/mcp/connection'); } catch { /* keep the error */ } }
      if (!ctl.isOpen()) return;
      if (info) { state.setMcpToken(!!info.token); render(info, null, e); } else { setBusy(btn, false); render(last, null, e); }
    }
  }

  /** "Generate a token": the server has none. With sign-in on, assistants that sign in can connect without it. */
  function generateBlock(oidc) {
    const gen = button({ label: 'Generate a token', icon: 'plus', variant: 'primary', class: 'mcp-generate',
      onClick: () => newToken(gen, '/api/mcp/token', 'Generating…', 'Token generated. Assistants can connect with it now.') });
    return el('div', { class: 'mcp-token mcp-no-token stack-sm' },
      el('p', { class: 'mcp-note' }, oidc
        ? 'This server has no access token yet, so only assistants that can sign in can connect. Generate one for the others; it is stored on the server and works at once.'
        : 'This server has no access token yet, so assistants cannot connect. Generate one; it is stored on the server and works at once.'),
      el('div', { class: 'btn-row' }, gen));
  }

  /** The token, Replace, and the copy-ready set-up for an administrator. `level` is the heading of the set-ups. */
  function tokenBlocks(info, url, level) {
    const token = info.token;
    const replace = info.token_fixed ? null : button({ label: 'Replace token', icon: 'refresh', size: 'sm', class: 'mcp-replace', onClick: async () => {
      const ok = await confirmDialog({
        title: 'Replace the access token?',
        message: 'The current token stops working at once. Every assistant that uses it must be set up again with the new token.',
        confirmLabel: 'Replace token', danger: true,
      });
      if (!ok || !ctl.isOpen()) return;
      newToken(replace, '/api/mcp/token/replace', 'Replacing…', 'New token made. The old one no longer works.');
    } });
    return [
      el('div', { class: 'mcp-token stack-sm' },
        valueRow({ label: 'Access token', value: token, secret: true }),
        el('p', { class: 'muted small mcp-note' }, 'Keep the token private: anyone who has it can use every recipe as an assistant can. The assistant’s edits are recorded as made by the shared “bearer” client, not by you.'),
        info.token_fixed
          ? el('p', { class: 'muted small mcp-fixed' }, 'This token is set in the server’s settings (mcp.token_file or SIMMER_MCP_TOKEN), so it cannot be replaced here. To change it, change the setting and restart the server.')
          : el('div', { class: 'btn-row' }, replace, el('span', { class: 'muted small' }, 'Makes a new token; the current one stops working at once.'))),
      el('div', { class: 'mcp-setups stack-sm' },
        el(level, { class: 'mcp-setups-title' }, 'Set up your assistant'),
        // closed until asked for: each text shows the token in clear
        el('p', { class: 'muted small' }, 'Each of these is complete, with the address and the token. Open the one for your assistant and copy it.'),
        setup({ id: 'claude-code', summary: 'Claude Code', intro: 'Run this command in a terminal.', text: claudeCodeCommand(url, token), copyLabel: 'Copy command', copied: 'Command' }),
        setup({ id: 'json', summary: 'Claude Desktop, Cursor and similar', intro: 'Paste this into your assistant’s MCP server settings.', text: configJson(url, token), copyLabel: 'Copy configuration', copied: 'Configuration' }),
        setup({ id: 'bridge', summary: 'An assistant without HTTP support', intro: 'These assistants start a local program. This uses mcp-remote (it needs Node.js) as a bridge to this server.', text: bridgeJson(url, token), copyLabel: 'Copy bridge configuration', copied: 'Bridge configuration' })),
    ];
  }

  /** The mode: a banner when MCP is off, else one line; with sign-in it is an upper limit. */
  function modeLine(mode, oidc) {
    if (mode === 'off') return banner({ kind: 'warn', role: null, message: 'MCP is switched off on this server (setting mcp.mode), so assistants cannot connect now.' });
    const line = (oidc ? SIGNIN_MODE_LINE : MODE_LINE)[mode];
    return line ? el('p', { class: 'mcp-mode', dataset: { mode } }, el('strong', {}, line[0]), line[1]) : null;
  }

  let last = null;
  // what the server's public metadata document says (signInFacts); only asked for someone who
  // may not ask /api/mcp/connection
  let facts = null;
  const render = (info, error, actionError) => {
    last = info;
    const known = state.mcp();
    const url = info?.url || facts?.url || localUrl();
    const mode = info?.mode || known.mode;
    // sign-in with an account (OIDC): the connection answer says so for an administrator, /api/me for everyone
    const oidc = info ? !!(info.oidc && info.oidc.enabled) : known.oidc === true;
    if (oidc) { renderSignIn(info, error, actionError, { known, url, mode }); return; }
    const kids = [valueRow({ label: 'Server address', value: url }), modeLine(mode, false)];
    if (actionError) kids.push(errorBanner(actionError));
    if (error) {
      kids.push(errorBanner(error));
    } else if (!info || !info.token_admin) {
      // not an administrator: the token is not shown; say who can help
      const has = known.token;
      kids.push(el('p', { class: 'muted small mcp-note' }, has
        ? 'Connecting also needs the access token, which only an administrator can see. Ask one for it.'
        : 'This server has no access token yet, so assistants cannot connect. Ask the administrator to generate one here.'));
    } else if (info.token == null) {
      kids.push(generateBlock(false));
    } else {
      kids.push(...tokenBlocks(info, url, 'h3'));
    }
    details.replaceChildren(...kids);
  };

  /**
   * With sign-in on: a "Sign in with your account" section for everyone, then the access token
   * under its own heading, or one line when the shared token is switched off on this server.
   */
  function renderSignIn(info, error, actionError, { known, url, mode }) {
    const admin = !!(info && info.token_admin);
    // an administrator is told by the connection answer; anyone else only knows whether a token is accepted
    const shared = info && info.oidc ? info.oidc.shared_token !== false : known.token;
    const host = hostOf(info && info.oidc ? info.oidc.issuer : facts?.issuer);
    const ids = { signIn: uid('mcp'), token: uid('mcp') };
    const signIn = el('section', { class: 'mcp-section mcp-signin stack-sm', 'aria-labelledby': ids.signIn },
      el('h3', { class: 'mcp-section-title', id: ids.signIn }, 'Sign in with your account'),
      valueRow({ label: 'Server address', value: url }),
      modeLine(mode, true),
      host ? el('p', { class: 'mcp-provider' }, 'Your assistant sends you to sign in at ', el('strong', {}, host), '.') : null,
      el('p', { class: 'muted small mcp-client-note' }, 'Some assistants, such as Home Assistant, also ask for a client ID and a client secret. These come from the sign-in provider, not from Simmer, which does not know them. Ask whoever runs the sign-in provider.'),
      homeAssistantSteps(url, host));
    const kids = [signIn];
    if (actionError) kids.push(errorBanner(actionError));
    if (error) {
      kids.push(errorBanner(error));
    } else if (!shared) {
      // a non-administrator cannot tell a switched-off token from one not made yet: say nothing about it
      if (admin) kids.push(el('p', { class: 'muted small mcp-token-off' }, 'The shared access token is switched off on this server, so only assistants that can sign in can connect.'));
    } else {
      const token = el('section', { class: 'mcp-section mcp-with-token stack-sm', 'aria-labelledby': ids.token },
        el('h3', { class: 'mcp-section-title', id: ids.token }, 'With the access token'));
      if (!admin) token.append(el('p', { class: 'muted small mcp-note' }, 'Assistants that cannot sign in connect with the access token, which only an administrator can see. Ask one for it.'));
      else if (info.token == null) token.append(generateBlock(true));
      else token.append(...tokenBlocks(info, url, 'h4'));
      kids.push(token);
    }
    details.replaceChildren(...kids);
  }

  if (!ask) {
    render(null);
    // the address of /mcp and the sign-in provider are public: the same for everyone who sees the dialog
    if (state.mcp().oidc) signInFacts().then((f) => { if (f && ctl.isOpen()) { facts = f; render(null); } });
    return ctl;
  }
  details.replaceChildren(el('div', { class: 'busy-line', role: 'status' }, spinner(), el('span', {}, 'Loading the connection details…')));
  api('/api/mcp/connection').then((info) => { if (info.token_admin) state.setMcpToken(info.token != null); if (ctl.isOpen()) render(info); }, (e) => { if (ctl.isOpen()) render(null, e); });
  return ctl;
}
