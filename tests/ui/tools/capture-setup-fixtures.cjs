'use strict';
// Record what the REAL server answers on the setup API and the settings API, as the fixture the
// stub replays (tests/ui/fixtures/setup-responses.json). Run it again when the API changes:
//
//   dev/cargo.sh build                                  # builds target/debug/simmer
//   node tests/ui/tools/capture-setup-fixtures.cjs [path/to/simmer]   # CAPTURE_PORT=… if 18474 is taken
//
// It starts the server twice, each time with an empty data directory under target/ and bound
// to 127.0.0.1: once with nothing set (setup, every Test call, finish, then the settings API as
// the new administrator), and once with settings given by variables behind a pretend HTTPS
// proxy (a fixed setting, the proxy suggestion, the limit on wrong codes). Nothing outside
// target/ is touched and no other machine is contacted: the addresses the Test calls try are on
// 127.0.0.1 port 1, where nothing listens. The data directory is written as /data in the
// fixture, and no setup code or password is kept.

const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');
const http = require('node:http');

const TOP = path.resolve(__dirname, '../../..');
const BIN = path.resolve(process.argv[2] || path.join(TOP, 'target/debug/simmer'));
const OUT = path.resolve(__dirname, '../fixtures/setup-responses.json');
const PASSWORD = 'correct horse battery';
const NOWHERE = '127.0.0.1:1';
// the two runs of the server listen here and one above; CAPTURE_PORT moves them when the port is taken
const PORT = Number(process.env.CAPTURE_PORT || 18474);

async function start(port, env) {
  const dir = fs.mkdtempSync(path.join(fs.mkdirSync(path.join(TOP, 'target/setup-fixtures'), { recursive: true }) || path.join(TOP, 'target/setup-fixtures'), 'run-'));
  const data = path.join(dir, 'data');
  fs.mkdirSync(data);
  const child = spawn(BIN, ['serve'], { env: { PATH: process.env.PATH, HOME: dir, NO_COLOR: '1', SIMMER_DATA_DIR: data, SIMMER_BIND: `127.0.0.1:${port}`, ...env }, stdio: ['ignore', 'pipe', 'pipe'] });
  let log = '';
  child.stdout.on('data', (d) => { log += d; });
  child.stderr.on('data', (d) => { log += d; });
  const t0 = Date.now();
  let code = null;
  while (!code) {
    if (Date.now() - t0 > 20000 || child.exitCode != null) { child.kill(); throw new Error('the server did not start:\n' + log); }
    await new Promise((r) => setTimeout(r, 100));
    const m = log.match(/setup code: ([A-Z0-9-]{19})/);
    if (m) code = m[1];
  }
  const url = `http://127.0.0.1:${port}`;
  const clean = (text) => text.split(data).join('/data').split(dir).join('/srv/simmer').split(os.userInfo().username).join('simmer');
  let cookie = null, csrf = null;
  /** One call; the answer as `{ status, body, headers? }` with the data directory written as /data. */
  const call = async (method, p, { body, headers = {}, withCode = false, session = false } = {}) => {
    const h = { ...headers };
    if (body !== undefined) h['content-type'] = 'application/json';
    if (withCode) h['x-setup-code'] = code;
    if (session && cookie) { h.cookie = cookie; if (method !== 'GET') h['x-csrf-token'] = csrf; }
    const r = await fetch(url + p, { method, headers: h, body: body === undefined ? undefined : JSON.stringify(body) });
    const text = clean(await r.text());
    let parsed; try { parsed = JSON.parse(text); } catch { parsed = text; }
    if (parsed && typeof parsed.csrf === 'string' && p !== '/api/login') parsed.csrf = '<token>';
    const out = { status: r.status, body: parsed };
    if (r.headers.get('retry-after')) out.retry_after = r.headers.get('retry-after');
    if (p === '/api/login' && r.ok) { cookie = (r.headers.get('set-cookie') || '').split(';')[0]; csrf = parsed.csrf; out.body = { ...parsed, csrf: '<token>' }; }
    return out;
  };
  const stop = () => new Promise((r) => { child.once('exit', r); child.kill('SIGTERM'); setTimeout(() => child.kill('SIGKILL'), 3000); }).then(() => fs.rmSync(dir, { recursive: true, force: true }));
  return { call, stop, code };
}

/**
 * A stand-in AI endpoint on this machine: GET /v1/models lists three models, one of them said to
 * read pictures and one an embedding model; /locked/v1 wants a key. POST /v1/chat/completions
 * answers the settings Test's tasks (src/setup/probe.rs) as a model would: `my-model` the text
 * task, `my-vision-model` the picture too; other names are not served (404, as llama-swap).
 */
async function aiEndpoint() {
  const json = (res, status, body) => { res.writeHead(status, { 'content-type': 'application/json' }); res.end(JSON.stringify(body)); };
  const server = http.createServer((req, res) => {
    if (req.url === '/v1/models') return json(res, 200, { object: 'list', data: [{ id: 'my-model' }, { id: 'my-vision-model', capabilities: { vision: true } }, { id: 'my-embedder', context_length: 8192 }] });
    if (req.url === '/locked/v1/models') return json(res, 401, { error: 'no key' });
    if (req.url === '/v1/chat/completions' && req.method === 'POST') {
      let body = '';
      req.on('data', (d) => { body += d; });
      req.on('end', () => {
        const q = JSON.parse(body);
        if (!['my-model', 'my-vision-model'].includes(q.model)) return json(res, 404, { error: 'no router for requested model' });
        const picture = body.includes('image_url');
        const said = !picture ? { eggs: 1, flour_g: 100 } : q.model === 'my-vision-model' ? { colours: ['red', 'green', 'blue'] } : { colours: [] };
        json(res, 200, { choices: [{ message: { role: 'assistant', content: JSON.stringify(said) } }] });
      });
      return;
    }
    res.writeHead(404); res.end();
  });
  await new Promise((r) => server.listen(0, '127.0.0.1', r));
  return { url: `http://127.0.0.1:${server.address().port}`, port: server.address().port, stop: () => new Promise((r) => server.close(r)) };
}

async function main() {
  if (!fs.existsSync(BIN)) throw new Error(`no server binary at ${BIN}: build it first (dev/cargo.sh build)`);
  const out = { _about: 'Answers of the real server, recorded by tests/ui/tools/capture-setup-fixtures.cjs. Do not edit by hand.' };

  // ---- a server with nothing set ----
  let s = await start(PORT, {});
  const C = { withCode: true };
  out.me_in_setup = await s.call('GET', '/api/me');
  out.health_in_setup = await s.call('GET', '/health');
  out.state_open = await s.call('GET', '/api/setup/state');
  out.state = await s.call('GET', '/api/setup/state', C);
  out.code_required = await s.call('POST', '/api/setup/test/database', { body: { kind: 'sqlite' } });
  out.code_invalid = await s.call('GET', '/api/setup/state', { headers: { 'x-setup-code': 'AAAA-AAAA-AAAA-AAAA' } });
  out.test = {
    database_sqlite: await s.call('POST', '/api/setup/test/database', { ...C, body: { kind: 'sqlite' } }),
    database_postgres_unreachable: await s.call('POST', '/api/setup/test/database', { ...C, body: { kind: 'postgres', url: `postgres://simmer:secret@${NOWHERE}/simmer` } }),
    database_postgres_no_url: await s.call('POST', '/api/setup/test/database', { ...C, body: { kind: 'postgres' } }),
    database_bad_address: await s.call('POST', '/api/setup/test/database', { ...C, body: { kind: 'postgres', url: 'mysql://x' } }),
    store_local: await s.call('POST', '/api/setup/test/store', { ...C, body: { kind: 'local' } }),
    store_git_unreachable: await s.call('POST', '/api/setup/test/store', { ...C, body: { kind: 'git', url: `ssh://git@${NOWHERE}/me/recipes.git`, branch: 'main' } }),
    store_git_missing_key: await s.call('POST', '/api/setup/test/store', { ...C, body: { kind: 'git', url: `ssh://git@${NOWHERE}/me/recipes.git`, ssh_key: '/data/ssh/id_ed25519' } }),
    store_git_no_url: await s.call('POST', '/api/setup/test/store', { ...C, body: { kind: 'git' } }),
    store_git_password: await s.call('POST', '/api/setup/test/store', { ...C, body: { kind: 'git', url: 'https://me:secret@git.example.org/me/recipes.git' } }),
    ai_unreachable: await s.call('POST', '/api/setup/test/ai', { ...C, body: { base_url: `http://${NOWHERE}/v1`, model: 'my-model' } }),
    ai_no_endpoint: await s.call('POST', '/api/setup/test/ai', { ...C, body: {} }),
    ai_bad_endpoint: await s.call('POST', '/api/setup/test/ai', { ...C, body: { base_url: 'ai.example.org' } }),
    ldap_simple_unreachable: await s.call('POST', '/api/setup/test/ldap', { ...C, body: { url: `ldap://${NOWHERE}`, name_pattern: 'uid={name},ou=users,dc=example,dc=org', name: 'alice', password: 'x' } }),
    ldap_advanced_unreachable: await s.call('POST', '/api/setup/test/ldap', { ...C, body: { url: `ldap://${NOWHERE}`, bind_dn: 'uid=simmer,ou=services,dc=example,dc=org', bind_password: 'x', user_base: 'ou=users,dc=example,dc=org', name: 'alice' } }),
    ldap_no_name: await s.call('POST', '/api/setup/test/ldap', { ...C, body: { url: `ldap://${NOWHERE}`, name_pattern: 'uid={name},dc=example,dc=org' } }),
    ldap_no_method: await s.call('POST', '/api/setup/test/ldap', { ...C, body: { url: `ldap://${NOWHERE}`, name: 'alice' } }),
    ldap_no_url: await s.call('POST', '/api/setup/test/ldap', { ...C, body: { name: 'alice' } }),
    ldap_simple_no_password: await s.call('POST', '/api/setup/test/ldap', { ...C, body: { url: `ldap://${NOWHERE}`, name_pattern: 'uid={name},dc=example,dc=org', name: 'alice' } }),
  };
  // an AI endpoint that answers (a stand-in on this machine); its port is written as 8080
  const ai = await aiEndpoint();
  const aiCall = async (body) => JSON.parse(JSON.stringify(await s.call('POST', '/api/setup/test/ai', { ...C, body })).split(`127.0.0.1:${ai.port}`).join('ai.example.org:8080'));
  // the times in the answers ("in 0.0 s") are written as 1.2 s, so a new recording differs only where the API does
  const steady = (v) => JSON.parse(JSON.stringify(v).replace(/ in \d+(\.\d)? s\b/g, ' in 1.2 s'));
  out.test.ai_ok = steady(await aiCall({ base_url: ai.url + '/v1', model: 'my-model', vision_model: 'my-vision-model' }));
  out.test.ai_ok_text_only = steady(await aiCall({ base_url: ai.url + '/v1', model: 'my-model' }));
  out.test.ai_vision_blind = steady(await aiCall({ base_url: ai.url + '/v1', model: 'my-model', vision_model: 'my-model' }));
  out.test.ai_part_vision = steady(await aiCall({ base_url: ai.url + '/v1', vision_model: 'my-vision-model', part: 'vision' }));
  out.test.ai_bare_name = steady(await aiCall({ base_url: ai.url + '/v1', model: 'org/my-model', part: 'text' }));
  out.test.ai_wrong_kind = steady(await aiCall({ base_url: ai.url + '/v1', model: 'my-embedder', part: 'text' }));
  out.test.ai_ok_no_model = await aiCall({ base_url: ai.url + '/v1' });
  out.test.ai_model_missing = steady(await aiCall({ base_url: ai.url + '/v1', model: 'another-model' }));
  out.test.ai_wants_key = await aiCall({ base_url: ai.url + '/locked/v1', model: 'my-model' });
  await ai.stop();
  // a PostgreSQL database that answers: only when CAPTURE_PG_URL names one (the test reads, it changes nothing)
  if (process.env.CAPTURE_PG_URL) out.test.database_postgres = await s.call('POST', '/api/setup/test/database', { ...C, body: { kind: 'postgres', url: process.env.CAPTURE_PG_URL } });
  else if (fs.existsSync(OUT) && require(OUT).test.database_postgres) out.test.database_postgres = require(OUT).test.database_postgres;
  out.finish_errors = {
    admin_password_required: await s.call('POST', '/api/setup/finish', { ...C, body: {} }),
    invalid_password: await s.call('POST', '/api/setup/finish', { ...C, body: { admin_password: 'short' } }),
    unknown_setting: await s.call('POST', '/api/setup/finish', { ...C, body: { admin_password: PASSWORD, set: { 'nothing.here': 1 } } }),
    secret_in_set: await s.call('POST', '/api/setup/finish', { ...C, body: { admin_password: PASSWORD, set: { 'ai.api_key': 'sk' } } }),
    wrong_kind: await s.call('POST', '/api/setup/finish', { ...C, body: { admin_password: PASSWORD, set: { 'ai.enabled': 'yes' } } }),
    bad_level: await s.call('POST', '/api/setup/finish', { ...C, body: { admin_password: PASSWORD, set: { 'access.add': 'everyone' } } }),
    admin_anyone: await s.call('POST', '/api/setup/finish', { ...C, body: { admin_password: PASSWORD, set: { 'access.admin': 'anyone' } } }),
    bad_origin: await s.call('POST', '/api/setup/finish', { ...C, body: { admin_password: PASSWORD, set: { 'server.public_origin': 'recipes.example.org/path' } } }),
    repo_password: await s.call('POST', '/api/setup/finish', { ...C, body: { admin_password: PASSWORD, set: { 'storage.repo_url': 'https://me:secret@git.example.org/me/recipes.git' } } }),
    setup_failed_database: await s.call('POST', '/api/setup/finish', { ...C, body: { admin_password: PASSWORD, secrets: { 'database.url': `postgres://simmer:secret@${NOWHERE}/simmer` } } }),
    setup_failed_store: await s.call('POST', '/api/setup/finish', { ...C, body: { admin_password: PASSWORD, set: { 'storage.repo_url': `ssh://git@${NOWHERE}/me/recipes.git` } } }),
    two_settings: await s.call('POST', '/api/setup/finish', { ...C, body: { admin_password: PASSWORD, set: { 'server.cookie_secure': true } } }),
    not_json_shape: await s.call('POST', '/api/setup/finish', { ...C, body: { password: PASSWORD } }),
    wrong_type: await s.call('POST', '/api/setup/finish', { ...C, body: { admin_password: PASSWORD, set: 'access.preset' } }),
  };
  out.state_after_failures = (await s.call('GET', '/api/setup/state', C)).body.existing;
  out.finish = await s.call('POST', '/api/setup/finish', { ...C, body: { admin_password: PASSWORD, set: { 'access.preset': 'shared', 'access.remove': 'admin', 'mcp.mode': 'read-only', 'ai.enabled': false } } });
  out.after_finish = {
    state: await s.call('GET', '/api/setup/state'),
    state_with_code: await s.call('GET', '/api/setup/state', C),
    finish_again: await s.call('POST', '/api/setup/finish', { ...C, body: { admin_password: PASSWORD } }),
    test: await s.call('POST', '/api/setup/test/database', { ...C, body: { kind: 'sqlite' } }),
    me: await s.call('GET', '/api/me'),
  };

  // ---- the settings API of the server that was just set up ----
  out.settings_anonymous = await s.call('GET', '/api/settings');
  out.login = await s.call('POST', '/api/login', { body: { uid: 'admin', password: PASSWORD } });
  const S = { session: true };
  out.settings = await s.call('GET', '/api/settings', S);
  out.settings_errors = {
    empty: await s.call('PUT', '/api/settings', { ...S, body: {} }),
    unknown_setting: await s.call('PUT', '/api/settings', { ...S, body: { set: { 'nothing.here': 1 } } }),
    secret_in_set: await s.call('PUT', '/api/settings', { ...S, body: { set: { 'ai.api_key': 'sk' } } }),
    not_a_secret: await s.call('PUT', '/api/settings', { ...S, body: { secrets: { 'ai.model': 'x' } } }),
    wrong_kind: await s.call('PUT', '/api/settings', { ...S, body: { set: { 'ai.enabled': 'yes' } } }),
    setting_locked: await s.call('PUT', '/api/settings', { ...S, body: { set: { 'storage.repo_branch': 'other' } } }),
    setting_not_editable: await s.call('PUT', '/api/settings', { ...S, body: { set: { 'server.bind': '0.0.0.0:9000' } } }),
    bad_level: await s.call('PUT', '/api/settings', { ...S, body: { set: { 'access.add': 'everyone' } } }),
    admin_anyone: await s.call('PUT', '/api/settings', { ...S, body: { set: { 'access.admin': 'anyone' } } }),
    bad_origin: await s.call('PUT', '/api/settings', { ...S, body: { set: { 'server.public_origin': 'recipes.example.org/path' } } }),
    bad_mcp_mode: await s.call('PUT', '/api/settings', { ...S, body: { set: { 'mcp.mode': 'everything' } } }),
    bad_unit_hint: await s.call('PUT', '/api/settings', { ...S, body: { set: { 'shopping.unit_hint': 'imperial' } } }),
    lock_out_no_login: await s.call('PUT', '/api/settings', { ...S, body: { set: { 'auth.local.enabled': false } } }),
    lock_out_no_admin: await s.call('PUT', '/api/settings', { ...S, body: { set: { 'auth.local.enabled': false, 'auth.ldap.url': `ldap://${NOWHERE}`, 'auth.ldap.name_pattern': 'uid={name},dc=example,dc=org' } } }),
    lock_out_host: await s.call('PUT', '/api/settings', { ...S, body: { set: { 'server.public_origin': 'https://recipes.example.org' } } }),
    two_settings: await s.call('PUT', '/api/settings', { ...S, body: { set: { 'server.cookie_secure': true } } }),
    not_json_shape: await s.call('PUT', '/api/settings', { ...S, body: { settings: { 'access.preset': 'kiosk' } } }),
    wrong_type: await s.call('PUT', '/api/settings', { ...S, body: { set: 'access.preset' } }),
  };
  out.settings_test = {
    database: await s.call('POST', '/api/settings/test/database', { ...S, body: {} }),
    store: await s.call('POST', '/api/settings/test/store', { ...S, body: {} }),
    ai_no_endpoint: await s.call('POST', '/api/settings/test/ai', { ...S, body: {} }),
  };
  out.settings_put = await s.call('PUT', '/api/settings', { ...S, body: { set: { 'access.preset': 'kiosk', 'access.add': 'anyone', 'mcp.mode': 'read-write', 'ai.enabled': true, 'ai.base_url': `http://${NOWHERE}/v1`, 'ai.model': 'my-model' }, secrets: { 'ai.api_key': 'sk-recorded' } } });
  out.settings_put_unset = await s.call('PUT', '/api/settings', { ...S, body: { unset: ['access.add'], secrets: { 'ai.api_key': null } } });
  // the long list of settings that are in no group is in `settings`; it is the same here
  for (const k of ['settings_put', 'settings_put_unset']) out[k].body.other = '(as in settings)';
  out.me_after_put = await s.call('GET', '/api/me', S);
  // settings the server takes although they cannot work as they are (the screens check these themselves)
  // (each is saved with a note in `warnings` that names what is missing)
  const brief = (r) => ({ status: r.status, changed: r.body && r.body.changed, warnings: r.body && r.body.warnings, state: r.body && r.body.state && { ai: r.body.state.ai, ldap: r.body.state.ldap, login: r.body.state.login } });
  out.accepted_as_they_are = {
    ai_on_without_endpoint: brief(await s.call('PUT', '/api/settings', { ...S, body: { set: { 'ai.enabled': true }, unset: ['ai.base_url', 'ai.model'] } })),
    ai_on_without_model: brief(await s.call('PUT', '/api/settings', { ...S, body: { set: { 'ai.base_url': `http://${NOWHERE}/v1` } } })),
    ldap_address_without_a_method: brief(await s.call('PUT', '/api/settings', { ...S, body: { set: { 'auth.ldap.url': `ldap://${NOWHERE}` } } })),
  };
  await s.stop();

  // ---- a server with settings from variables, reached through a pretend HTTPS proxy ----
  s = await start(PORT + 1, { SIMMER_MCP_MODE: 'read-only', SIMMER_LLM_API_KEY: 'sk-from-the-environment', SIMMER_LLM_BASE_URL: `http://${NOWHERE}/v1`, SIMMER_DATABASE_URL: 'sqlite:/data/simmer.db'.replace('/data', path.join(TOP, 'target/setup-fixtures/never-opened')) });
  const proxy = { 'x-forwarded-proto': 'https', 'x-forwarded-host': 'recipes.example.org', 'x-forwarded-for': '203.0.113.7' };
  out.fixed = {
    state: await s.call('GET', '/api/setup/state', { withCode: true, headers: proxy }),
    setting_fixed: await s.call('POST', '/api/setup/finish', { withCode: true, body: { admin_password: PASSWORD, set: { 'mcp.mode': 'off' } } }),
  };
  let last = null;
  for (let i = 0; i < 11; i++) last = await s.call('GET', '/api/setup/state', { headers: { 'x-setup-code': 'AAAA-AAAA-AAAA-AAAA' } });
  out.too_many_attempts = last;
  out.too_many_attempts_right_code = await s.call('GET', '/api/setup/state', { withCode: true });
  await s.stop();

  // the ports are written as the usual ones, whatever CAPTURE_PORT said
  fs.writeFileSync(OUT, JSON.stringify(out, null, 1).split(path.join(TOP, 'target/setup-fixtures/never-opened')).join('/data').split(`127.0.0.1:${PORT}`).join('127.0.0.1:18474').split(`127.0.0.1:${PORT + 1}`).join('127.0.0.1:18475') + '\n');
  console.log('wrote', path.relative(TOP, OUT));
}

main().catch((e) => { console.error(e); process.exit(1); });
