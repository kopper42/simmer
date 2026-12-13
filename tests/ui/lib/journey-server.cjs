'use strict';
// The server of the journey tests (tests/ui/journey/): the production program, started the
// way an installation starts it, on an empty data directory. No test hooks: the tests see only
// what a person sees (the page) and what an administrator sees (the server's log).
//
// Two ways to start it, chosen by the environment (tests/ui/run-journey.sh sets these):
//   SIMMER_IMAGE=simmer:pubprep   the release container image: `docker run` with a volume at /data
//   SIMMER_BIN=target/debug/simmer   a binary from `cargo build`, with a data directory
// Others:
//   JOURNEY_DATA      the data: a docker volume (image) or a directory (binary). Unset: a new one
//                     is made, and removed when the process exits.
//   JOURNEY_HOME      binary only: its HOME (git and ssh read it). Unset: a new directory.
//   JOURNEY_PORT      the port on 127.0.0.1. Unset: a free one. It stays the same across restarts,
//                     so the browser keeps its cookies.
//   JOURNEY_DB_URL    a PostgreSQL address as the server reaches it; chosen on the setup screen.
//                     Unset: SQLite (the default the setup screen offers).
//   JOURNEY_DOCKER_NETWORK   image only: `host` (the server binds to 127.0.0.1 on the host's own
//                     network, so it can reach a database on the host's 127.0.0.1) or the name of
//                     a docker network to join. Unset: the default network, with the port
//                     published on 127.0.0.1 only.
//   JOURNEY_RUN_ID    a label put on every container, so a runner can remove them after a crash.
//   DOCKER            docker or podman (default docker).

const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const net = require('node:net');
const crypto = require('node:crypto');
const { spawn, execFileSync } = require('node:child_process');

const DOCKER = process.env.DOCKER || 'docker';
const RUN_ID = process.env.JOURNEY_RUN_ID || crypto.randomBytes(4).toString('hex');

/** How the server is started, or why it cannot be: `{ mode, what } | { skip }`. */
function config() {
  const image = process.env.SIMMER_IMAGE, bin = process.env.SIMMER_BIN;
  if (image && bin) return { error: 'set SIMMER_IMAGE or SIMMER_BIN, not both' };
  if (image) return { mode: 'image', what: image };
  if (bin) {
    const p = path.resolve(bin);
    if (!fs.existsSync(p)) return { error: `SIMMER_BIN: no such file: ${p}` };
    return { mode: 'bin', what: p };
  }
  return { error: 'set SIMMER_IMAGE (a release image) or SIMMER_BIN (a built binary); tests/ui/run-journey.sh does' };
}

const freePort = () => new Promise((resolve, reject) => {
  const s = net.createServer();
  s.on('error', reject);
  s.listen(0, '127.0.0.1', () => { const { port } = s.address(); s.close(() => resolve(port)); });
});
const stripAnsi = (t) => t.replace(/\x1b\[[0-9;]*m/g, '');
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const docker = (args) => execFileSync(DOCKER, args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();

/**
 * The data the server keeps between starts, and the program. `start()` starts it (again);
 * `stop()` stops it the way `docker stop` or a service manager does (SIGTERM); `close()` stops
 * it and removes what this object made.
 */
class JourneyServer {
  constructor() {
    const c = config();
    if (c.error) throw new Error(c.error);
    Object.assign(this, c);
    this.dbUrl = process.env.JOURNEY_DB_URL || null;
    this.network = process.env.JOURNEY_DOCKER_NETWORK || '';
    this.starts = 0;
    this.child = null;      // the server (binary) or `docker logs -f` (image)
    this.container = null;
    this.logs = [];         // the log of each start, as text without colours
    this.made = [];         // what close() removes
  }

  async init() {
    this.port = Number(process.env.JOURNEY_PORT) || await freePort();
    this.url = `http://127.0.0.1:${this.port}`;
    this.data = process.env.JOURNEY_DATA || null;
    if (this.mode === 'image') {
      if (!this.data) {
        this.data = `simmer-journey-${RUN_ID}`;
        docker(['volume', 'create', '--label', `simmer-journey=${RUN_ID}`, this.data]);
        this.made.push(() => docker(['volume', 'rm', '-f', this.data]));
      }
    } else {
      if (!this.data) {
        this.data = fs.mkdtempSync(path.join(os.tmpdir(), 'simmer-journey-'));
        this.made.push(() => fs.rmSync(this.data, { recursive: true, force: true }));
      }
      this.home = process.env.JOURNEY_HOME || null;
      if (!this.home) {
        this.home = fs.mkdtempSync(path.join(os.tmpdir(), 'simmer-journey-home-'));
        this.made.push(() => fs.rmSync(this.home, { recursive: true, force: true }));
      }
    }
    return this;
  }

  /** The log of the current (last) start. */
  log() { return this.logs[this.logs.length - 1] || ''; }

  /** Start the server and wait until it answers. */
  async start() {
    if (this.child) throw new Error('the server is running already');
    const n = ++this.starts;
    this.logs.push('');
    const append = (d) => {
      const i = this.logs.length - 1;
      this.logs[i] = (this.logs[i] + stripAnsi(String(d))).slice(-400000);
    };
    if (this.mode === 'image') {
      const name = `simmer-journey-${RUN_ID}-${n}`;
      const args = ['run', '-d', '--name', name, '--label', `simmer-journey=${RUN_ID}`, '-v', `${this.data}:/data`, '-e', 'NO_COLOR=1'];
      if (this.network === 'host') args.push('--network', 'host', '-e', `SIMMER_BIND=127.0.0.1:${this.port}`);
      else {
        if (this.network) args.push('--network', this.network);
        args.push('-p', `127.0.0.1:${this.port}:8080`);
      }
      args.push(this.what);   // the image's own command: `serve`
      docker(args);
      this.container = name;
      this.child = spawn(DOCKER, ['logs', '-f', name], { stdio: ['ignore', 'pipe', 'pipe'] });
    } else {
      // only what an installation would have: no variables of this shell leak in
      const home = this.home;
      this.child = spawn(this.what, ['serve'], {
        env: { PATH: process.env.PATH, HOME: home, NO_COLOR: '1', SIMMER_DATA_DIR: this.data, SIMMER_BIND: `127.0.0.1:${this.port}` },
        stdio: ['ignore', 'pipe', 'pipe'],
      });
    }
    this.child.stdout.on('data', append);
    this.child.stderr.on('data', append);
    const child = this.child;
    const exited = new Promise((r) => child.once('exit', r));
    this.exited = exited;
    const t0 = Date.now();
    for (;;) {
      if (Date.now() - t0 > 90000) throw new Error(`the server did not answer within 90 s:\n${this.log().slice(-4000)}`);
      if (child.exitCode != null || (this.container && !this.running())) throw new Error(`the server stopped while starting:\n${this.log().slice(-4000)}`);
      try {
        const r = await fetch(this.url + '/health', { signal: AbortSignal.timeout(2000) });
        await r.arrayBuffer();
        // the log line of the listener comes before the first answer; give the log a moment
        if (/listening/.test(this.log())) break;
      } catch {}
      await sleep(250);
    }
    return this;
  }

  running() {
    try { return docker(['inspect', '-f', '{{.State.Running}}', this.container]) === 'true'; } catch { return false; }
  }

  /** Wait until the current log matches `re`; the match. */
  async waitForLog(re, ms = 20000) {
    const t0 = Date.now();
    for (;;) {
      const m = this.log().match(re);
      if (m) return m;
      if (Date.now() - t0 > ms) throw new Error(`not in the server's log within ${ms} ms: ${re}\n${this.log().slice(-4000)}`);
      await sleep(100);
    }
  }

  /** The setup code the server printed at this start (as an administrator reads it from the log). */
  async setupCode() {
    return (await this.waitForLog(/setup code: ([A-Z0-9]{4}(?:-[A-Z0-9]{4}){3})/))[1];
  }

  /** Stop with SIGTERM, as `docker stop` does; the exit status of the server. */
  async stop() {
    if (!this.child) return null;
    let status;
    if (this.mode === 'image') {
      try { docker(['stop', '-t', '20', this.container]); } catch {}
      try { status = Number(docker(['inspect', '-f', '{{.State.ExitCode}}', this.container])); } catch {}
      await Promise.race([this.exited, sleep(5000)]);
      this.child.kill();
      try { docker(['rm', '-f', this.container]); } catch {}
      this.container = null;
    } else {
      this.child.kill('SIGTERM');
      const t = setTimeout(() => this.child && this.child.kill('SIGKILL'), 20000);
      await this.exited;
      clearTimeout(t);
      status = this.child.exitCode;
    }
    this.child = null;
    return status;
  }

  async restart() { await this.stop(); return this.start(); }

  async close() {
    await this.stop().catch(() => {});
    for (const f of this.made.reverse()) { try { f(); } catch {} }
    this.made = [];
  }
}

async function journeyServer() { return new JourneyServer().init(); }

module.exports = { journeyServer, config };
