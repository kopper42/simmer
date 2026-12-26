# Video import tools (yt-dlp)

Drafting a recipe from a video link ([DRAFTS.md](DRAFTS.md#video-links)) runs `yt-dlp`. The video
sites change often, and an old yt-dlp fails with 502 `fetch_failed`, so yt-dlp needs a new version
more often than Simmer does. An administrator can see its version and install a newer release in
the web UI: **Settings, Server, Video import tools**. By default nothing happens on a schedule:
every check and every update is a button an administrator presses. An administrator can switch
on an automatic check, daily or weekly (section 2); it only checks, and never installs anything.

## 1. The two kinds of copy

| Copy | Where | Who changes it |
|---|---|---|
| **Bundled** | The program at `drafts.video_ytdlp` (`SIMMER_DRAFT_VIDEO_YTDLP`). In the image: `/usr/local/bin/yt-dlp`, pinned in the `Dockerfile`. On your own machine: a system package, pipx, or a file you put there. | Never Simmer. A new image, or whoever installed it. |
| **Managed** | `<data directory>/tools/yt-dlp/versions/<version>/yt-dlp`, one directory per version, with `state.json` beside `versions/`. | Simmer, when an administrator presses "Update now" or "Restore previous version". |

Which one a video is read with:

1. The active managed copy, if there is one and it passed its check at start (section 4).
2. But the bundled program when it is newer than that copy (an image newer than your last
   update brings a newer yt-dlp; it is not hidden by an older managed copy). Settings says so.
3. Otherwise the bundled program.

`drafts.video_ytdlp` must still be set for video links to be on, also when a managed copy is used.

### Who keeps it up to date: `drafts.video_ytdlp_updates`

| Value | Meaning |
|---|---|
| `managed` (default) | Administrators install releases in Settings. |
| `external` | yt-dlp is kept up to date outside Simmer (your package manager, a new image). The bundled program is always used, a managed copy is ignored, and Settings offers only "Check for updates" and says how to update. Update and Restore answer 409. |

It is a setting of the config file or the environment and applies after a restart
([SETTINGS.md](SETTINGS.md)). Use `external` when yt-dlp comes from a package that must stay the
only copy, or when the data directory may not hold programs.

## 2. What the section shows and does

- **Installed version**, where it comes from, who updates it, the **previous version** (what
  "Restore previous version" would bring back), the version of **Deno**, and a problem found at
  start.
- **Check for updates** asks the GitHub API for the latest stable release of
  [yt-dlp/yt-dlp](https://github.com/yt-dlp/yt-dlp/releases) and shows its version, date, release
  page and **release notes** (as plain text). The time of the last check, what it found and a
  failure are kept in `state.json`. Opening the section contacts nobody.
- **Update now** installs the latest stable release (section 3). It runs on the server; the
  section shows each step (asking for the release, downloading with the bytes, checking the
  checksum, trying the program, switching) and then the outcome, which stays until the next one,
  also after a restart. Leaving the page does not stop it. When the version in use is already the
  latest, nothing is downloaded.
- **Restore previous version** makes the previous copy the active one again, after checking its
  hash. The copy it replaces becomes the previous one, so a restore can be undone the same way.
  The previous copy can be an earlier managed version or the bundled program.
- **Automatic check**: the setting below, with its own Save button, and when the next check is
  due.

### The automatic check: `drafts.video_ytdlp_check`

| Value | Meaning |
|---|---|
| `off` (default) | Simmer asks GitHub only when an administrator presses "Check for updates" or "Update now". With this value nothing connects to GitHub that nobody asked for. |
| `daily`, `weekly` | The server asks GitHub for the latest release by itself, once a day or once a week, and records it as "Check for updates" does. |

- **What is sent.** The same request as "Check for updates": `GET
  https://api.github.com/repos/yt-dlp/yt-dlp/releases/latest`, with Simmer's user agent and
  nothing about the server, its recipes or its users. Nothing is downloaded and nothing is
  installed, in either update mode: with `external` the check only tells, as the button does.
- **Who checks.** Only the HTTP server (`simmer serve`). `simmer mcp-stdio`
  (`deploy/simmer-mcp-stdio`) and the other commands never check by themselves; they read the
  result from `state.json` like the rest.
- **When.** Only while video links are available: `drafts.video_ytdlp` is set and AI drafts are
  on (as `drafts.video` of `GET /api/me`). Otherwise nobody is contacted. The next check is due
  one day or one week after the last one, pressed or automatic, as recorded in `state.json`, so
  a restart does not cause a check. A new start waits 10 minutes and up to 20 more, chosen at
  random, before its first check, so a server that restarts again and again does not call GitHub
  every time. No check is made while an update or a restore runs; it comes at the next minute.
- **A check that fails** (GitHub cannot be reached) is not tried again sooner: the next one is
  due after the usual interval, a day or a week later. It is shown in "Last checked" ("automatic.
  It did not succeed: …") and in the log, but not as the warning "The last check failed", which
  is kept for a check an administrator pressed.
- **Changing it.** In the section, or in the config file or the environment
  (`SIMMER_DRAFT_VIDEO_YTDLP_CHECK`). A change in Settings applies at once, without a restart
  (it is a live setting, [SETUP_API.md](SETUP_API.md#7-settings-api)); `off` stops further
  checks. A value given by a variable is shown as fixed and cannot be changed there.

### When a newer release is known

When the last check (pressed or automatic) found a release newer than the yt-dlp in use:

- **A marker** for administrators: a dot on the main menu's button and on its Settings item, and
  on "Video import tools" in the list of settings sections. It comes from `GET /api/me`
  (`ytdlp_update`, administrators only), which reads the recorded check and the version in use
  as already known: it asks nobody and runs no program. The server asks the bundled program's
  `--version` once, about a minute after it starts, when a check has found a release; until
  then the version in use is not known there, and the marker is not shown. Others see nothing.
- **A video that cannot be read** (502 `fetch_failed`) gets one more sentence: "A newer yt-dlp
  (2026.12.20) is available; an administrator can install it in Settings, Video import
  tools." With `external`: "…; it should be updated the way it was installed." Nobody is asked
  and nothing more is run at that moment: only the recorded check and the version in use as
  already known are used (so, as for the marker, not in the first minute after a start). Two
  failures never get it, as a newer yt-dlp does not help with them: YouTube asking the server to
  sign in to prove it is not a bot, and Vimeo asking for a login ([DRAFTS.md](DRAFTS.md), the
  `fetch_failed` row of "Errors").

Only an administrator sees the section, and the routes ask for one whatever `access.admin` says
(like the rest of the settings API, [SETUP_API.md](SETUP_API.md#7-settings-api)). The changes
need the session's CSRF token. The routes are not exposed over MCP.

| Route | What |
|---|---|
| `GET /api/settings/yt-dlp` | The whole state (below). Runs the bundled program's and Deno's `--version` (remembered until their file changes); contacts nobody. |
| `PUT /api/settings` | Changes `drafts.video_ytdlp_check`, as every live setting ([SETUP_API.md](SETUP_API.md#7-settings-api)). |
| `POST /api/settings/yt-dlp/check` | Asks GitHub; answers the state. 502 `bad_gateway` when GitHub cannot be asked (recorded in `last_check.error`). |
| `POST /api/settings/yt-dlp/update` | 202 with the state; the update runs in the background. 409 `conflict` while an update or a restore runs, with `external`, or when video links are off (`drafts.video_ytdlp` unset). |
| `POST /api/settings/yt-dlp/restore` | Answers the state. 409 `conflict` when there is no previous copy, when it is missing or changed on disk, while an update runs, or with `external`. |

None of them takes a body, a path, an address or a version: the release is always the latest
stable one, and restore always goes to the recorded previous copy.

The state:

```json
{
  "enabled": true,
  "mode": "managed",
  "active": { "source": "managed", "version": "2026.12.20", "path": "/data/tools/yt-dlp/versions/2026.12.20/yt-dlp" },
  "note": null,
  "bundled": { "path": "/usr/local/bin/yt-dlp", "version": "2026.12.06", "error": null },
  "previous": { "source": "bundled", "version": "2026.12.06" },
  "problem": null,
  "last_check": { "at": "2026-12-21T09:00:00Z", "latest": { "...": "as latest" }, "error": null, "by": "admin" },
  "latest": { "version": "2026.12.20", "published_at": "2026-12-20T08:00:00+00:00", "notes": "…", "url": "https://github.com/yt-dlp/yt-dlp/releases/tag/2026.12.20" },
  "update_available": false,
  "last_action": { "action": "update", "at": "2026-12-21T09:00:05Z", "ok": true, "message": "yt-dlp 2026.12.20 is installed and used from now on.", "version": "2026.12.20", "by": "alex" },
  "job": { "state": "idle" },
  "can_update": true,
  "can_restore": true,
  "deno": { "path": "/usr/local/bin/deno", "version": "2.9.8" },
  "managed_dir": "/data/tools/yt-dlp",
  "limits": { "program_max_bytes": 33554432, "release_json_max_bytes": 2097152, "notes_max_chars": 20000, "max_redirects": 5 },
  "schedule": { "every": "weekly", "scheduler": true, "next_at": "2026-12-28T09:00:00Z" }
}
```

`last_check.by` is `admin` (pressed) or `schedule` (the automatic check); a `state.json` written
before it existed has no `by` and is read as `admin`. `schedule` is the setting, whether this
process runs the automatic check, and when the next one is due (`null` when it is off, when
video links are off, or in a process that does not check).

While an update runs, `job` is `{"state": "running", "action": "update", "step": "checking" |
"downloading" | "verifying" | "testing" | "activating", "version", "bytes", "total",
"started_at"}`. `note` says when a newer bundled program is used instead of the managed copy;
`problem` when the managed copy failed its check at start.

## 3. How an update works

1. **The release.** `GET https://api.github.com/repos/yt-dlp/yt-dlp/releases/latest`. A draft or
   a pre-release is refused. Its tag must be a version of the form `2026.12.06` or `2026.12.06.1`;
   anything else is refused before it is used anywhere. Every address after this one is built
   from that checked version (`https://github.com/yt-dlp/yt-dlp/releases/download/<version>/…`);
   no address is taken from the answer.
2. **The checksum and its signature.** The release's `SHA2-256SUMS` and `SHA2-256SUMS.sig`. The
   signature must verify over the exact bytes of `SHA2-256SUMS` with yt-dlp's release key, which
   is built into Simmer (fingerprint `AC0C BBE6 848D 6A87 3464 AF4E 57CF 6593 3B5A 7581`, the
   `public.key` of yt-dlp's repository), or with the key in the file named by
   `drafts.video_ytdlp_extra_key`. Only then is the line for `yt-dlp` taken from it. There is no
   fallback: no signature, a signature that does not verify, or an additional key file that
   cannot be read or holds no usable key refuses the update before the program is downloaded,
   and the copy in use stays.
3. **The download.** The release file `yt-dlp` (the Python zip program, the same file the image
   carries, about 3 MB) into a new staging directory `tools/yt-dlp/staging-<random>/` (mode 700),
   hashed while it is written.
4. **The check.** The hash must be the one in `SHA2-256SUMS`; otherwise the file is deleted
   without ever being run.
5. **The try.** The file is made runnable and run once as `yt-dlp --ignore-config --version`
   (no shell, stdin closed, 30 seconds, in its own process group, which is killed with every
   program it started when the run ends; output read with a cap of 4 KiB). It must print the release's version exactly. A program
   that does not start here (no Python 3.10 or newer, a data directory mounted `noexec`) or says
   another version is refused.
6. **The switch.** The staging directory is renamed to `versions/<version>/`, and `state.json`
   is written to a temporary file, synced and renamed over the old one. A crash at any point leaves
   the old state or the new one, never a mixture, and never a half-written program in use.
7. **Clean-up.** Copies that are neither the active nor the previous one, and staging directories
   left by a crash, are removed, but only when no video is being read at that moment, by this
   server or by another process on the same data directory (section 4); otherwise at the next
   update.

A failure at any step leaves the copy in use as it was; the staging directory is removed and the
outcome says what went wrong ("The update failed, and the yt-dlp in use was not changed: …").

**Limits.** Requests use HTTPS only, follow at most 5 redirects, each only to `api.github.com`,
`github.com`, `objects.githubusercontent.com` or `release-assets.githubusercontent.com`, connect
within 10 seconds, and finish within 30 seconds (the release) or 300 seconds (each download). The
release answer may be at most 2 MiB, the checksum file and its signature 64 KiB each, the program 32 MiB. Release notes
are kept to 20,000 characters.

**One at a time.** A second update, or a restore, while one runs answers 409. Settings changes
(`PUT /api/settings`) do not touch the copies or a running update.

**Videos being read.** A video read starts with the copy that is active at that moment and keeps
it to its end; the next one uses the new copy. A copy in use by a run is never removed under it,
also when the run is in another process (section 4). An update that must replace a broken copy
of the same version while a video is being read fails with "a video is being read right now; try
again when it is done" and changes nothing. The limit of yt-dlp runs at the same time
(`drafts.video_max_concurrent`) is unchanged.

**An update that stops.** If an update ends without an outcome (a bug in the server, or the
server shutting down while it runs), Settings shows "The update stopped unexpectedly, and the
yt-dlp in use was not changed." and a new update can be started at once.

## 4. At start, and after a restart

`state.json` is read when the server starts. The active managed copy is hashed again and compared
with the hash recorded when it was installed. A copy that is missing or was changed on disk is
not run: the bundled program is used, and Settings shows why ("The installed copy is not used").
An update installs a good copy again; a restore goes back to the previous one. A `state.json` that
cannot be read, or names something that is not a version, is treated the same way.

Other processes of the same server (`simmer mcp-stdio`, the CLI) read `state.json` when they
start, and again before a video is read whenever it has changed since (an update or a restore
made by the server). So they use an update from their next video on, with the same hash check as
at start. A `state.json` they cannot read, or of a format they do not know, changes nothing: they
keep the copy they used and log a warning once.

Every process that runs a managed copy holds the lock file `tools/yt-dlp/.lock` shared for the
length of the run (an `flock`, like the repository lock `repo.lock`). The server removes a copy
only while it holds that lock alone, and never waits for it: while a video is being read in any
process, old copies are kept until a later update. The lock ends with the process that held it,
so a crash leaves no stale lock. If the lock file cannot be created or locked, the video is read
with the bundled program and a warning is logged. The processes must run as the same user (the
deployment already requires that for the repository lock).

## 5. Files and permissions

```
<data directory>/tools/yt-dlp/          mode 700
  state.json                            which copy is active, which is previous, their hashes,
                                        the last check (and who started it) and the last outcome
  .lock                                 mode 600, the lock taken while a copy runs or is removed
                                        (section 4); empty, never removed
  versions/<version>/yt-dlp             mode 755 (inside the 700 directory)
  staging-<random>/                     only while an update runs
```

- The server's user must be able to write the data directory (it already must) and run programs
  from it: the data directory must not be mounted `noexec`. If it must be, use
  `drafts.video_ytdlp_updates = "external"`.
- **Containers.** `/data` is the volume that already holds everything else, so an installed copy
  survives a restart and a new container, and goes away with the volume. A read-only root file
  system is fine: nothing outside `/data` is written. The image keeps its own pinned copy, which is
  the bundled program and the fallback.
- **systemd** (`deploy/simmer.service`). The data directory `/var/lib/simmer` is in
  `ReadWritePaths`, and the unit does not forbid running programs from it, so nothing changes.
  The server must be able to reach `api.github.com` and `github.com` over HTTPS, and GitHub's file
  hosts (`objects.githubusercontent.com`, `release-assets.githubusercontent.com`).
- **Backups.** The copies are not in a backup and need not be: they are downloaded again by
  "Update now". [BACKUP.md](BACKUP.md) is unchanged.
- **Python.** The managed copy is the Python zip program, as in the image. A host with yt-dlp's
  stand-alone build and no Python 3.10 or newer fails at step 5 and keeps its copy; use
  `external` there.
- **Environment.** yt-dlp, bundled or installed, never sees the server's settings and secrets.
  Every run gets only these variables of the server's environment, when they are set: `PATH`,
  `HOME`, `LANG`, `LC_ALL`, `LC_CTYPE`, `TZ`, `TMPDIR`, `XDG_CACHE_HOME`, `DENO_DIR`, the proxy
  variables (`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY`, also in lower case) and the
  certificate variables (`SSL_CERT_FILE`, `SSL_CERT_DIR`, `REQUESTS_CA_BUNDLE`).

## 6. Deno

Recent yt-dlp needs a JavaScript runtime for YouTube and uses Deno by default. Simmer **does not
update Deno**: the image carries a pinned Deno beside yt-dlp, and a new image brings a newer one.
On your own machine, install and update Deno the way you installed it (it must be on the `PATH` of
the service). Settings shows the Deno version found on the `PATH`. When a new yt-dlp needs a newer
Deno than the one installed, YouTube videos fail with 502 `fetch_failed` mentioning the JavaScript
runtime; restore the previous version until Deno is updated.

## 7. Going back without the web UI

Every step can be undone by hand while the server is stopped:

- Use the bundled program again: delete `<data directory>/tools/yt-dlp/` (or set
  `drafts.video_ytdlp_updates = "external"`) and start the server. A `simmer mcp-stdio` that is
  still running follows the deleted `state.json` and uses the bundled program from its next video
  on.
- The server never writes the bundled program, so a broken managed copy can never break it.
