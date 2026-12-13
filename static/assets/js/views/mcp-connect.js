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
import { el } from '../core/dom.js';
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

const MODE_LINE = Object.freeze({
  'read-only': ['Read-only: ', 'assistants can search and read the recipes here, and cannot change anything.'],
  'read-write': ['Read-write: ', 'assistants can search, read, add, change and delete recipes here.'],
});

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

  let last = null;
  const render = (info, error, actionError) => {
    last = info;
    const known = state.mcp();
    const url = info?.url || localUrl();
    const mode = info?.mode || known.mode;
    const kids = [valueRow({ label: 'Server address', value: url })];
    if (mode === 'off') {
      kids.push(banner({ kind: 'warn', role: null, message: 'MCP is switched off on this server (setting mcp.mode), so assistants cannot connect now.' }));
    } else if (MODE_LINE[mode]) {
      kids.push(el('p', { class: 'mcp-mode', dataset: { mode } }, el('strong', {}, MODE_LINE[mode][0]), MODE_LINE[mode][1]));
    }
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
      const gen = button({ label: 'Generate a token', icon: 'plus', variant: 'primary', class: 'mcp-generate',
        onClick: () => newToken(gen, '/api/mcp/token', 'Generating…', 'Token generated. Assistants can connect with it now.') });
      kids.push(el('div', { class: 'mcp-token mcp-no-token stack-sm' },
        el('p', { class: 'mcp-note' }, 'This server has no access token yet, so assistants cannot connect. Generate one; it is stored on the server and works at once.'),
        el('div', { class: 'btn-row' }, gen)));
    } else {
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
      kids.push(el('div', { class: 'mcp-token stack-sm' },
        valueRow({ label: 'Access token', value: token, secret: true }),
        el('p', { class: 'muted small mcp-note' }, 'Keep the token private: anyone who has it can use every recipe as an assistant can. The assistant’s edits are recorded as made by the shared “bearer” client, not by you.'),
        info.token_fixed
          ? el('p', { class: 'muted small mcp-fixed' }, 'This token is set in the server’s settings (mcp.token_file or SIMMER_MCP_TOKEN), so it cannot be replaced here. To change it, change the setting and restart the server.')
          : el('div', { class: 'btn-row' }, replace, el('span', { class: 'muted small' }, 'Makes a new token; the current one stops working at once.'))));
      kids.push(el('div', { class: 'mcp-setups stack-sm' },
        el('h3', { class: 'mcp-setups-title' }, 'Set up your assistant'),
        // closed until asked for: each text shows the token in clear
        el('p', { class: 'muted small' }, 'Each of these is complete, with the address and the token. Open the one for your assistant and copy it.'),
        setup({ id: 'claude-code', summary: 'Claude Code', intro: 'Run this command in a terminal.', text: claudeCodeCommand(url, token), copyLabel: 'Copy command', copied: 'Command' }),
        setup({ id: 'json', summary: 'Claude Desktop, Cursor and similar', intro: 'Paste this into your assistant’s MCP server settings.', text: configJson(url, token), copyLabel: 'Copy configuration', copied: 'Configuration' }),
        setup({ id: 'bridge', summary: 'An assistant without HTTP support', intro: 'These assistants start a local program. This uses mcp-remote (it needs Node.js) as a bridge to this server.', text: bridgeJson(url, token), copyLabel: 'Copy bridge configuration', copied: 'Bridge configuration' })));
    }
    details.replaceChildren(...kids);
  };

  if (!ask) { render(null); return ctl; }
  details.replaceChildren(el('div', { class: 'busy-line', role: 'status' }, spinner(), el('span', {}, 'Loading the connection details…')));
  api('/api/mcp/connection').then((info) => { if (info.token_admin) state.setMcpToken(info.token != null); if (ctl.isOpen()) render(info); }, (e) => { if (ctl.isOpen()) render(null, e); });
  return ctl;
}
