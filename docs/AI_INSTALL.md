# Installing Simmer: instructions for an AI assistant

You are an AI assistant, and a person has asked you to install Simmer on a computer. This file
is the whole procedure for release **0.1.0-rc.10**; every command in it is meant to be run as
written. Follow one of the two paths. Do not improvise steps that are not here: if something
fails in a way this file does not cover, stop and tell the person what you saw.

## 1. Ask, then check

Ask the person only these, and only what you cannot find out yourself:

1. **Who should reach it?** One of three. The default is the first.
   - **This computer only.** Only a browser on the machine where Simmer runs can open it.
   - **The home network.** Other devices at home open it by the machine's address. Passwords
     travel unencrypted on that network, which is fine at home.
   - **The internet, over HTTPS.** Needs a domain name that points at the machine and ports 80
     and 443 reachable from outside. Use the `https-proxy` example of
     [INSTALL.md](INSTALL.md#1-compose) and its comments; this file does not cover it further.
2. **Is the machine the one you are running on, or one you reach over SSH?** If over SSH and
   the answer to 1 is "this computer only", the person's browser is on another machine: see
   [section 5](#5-hand-over).
3. **Docker or from source?** Only if both are possible. Use path A when the checks below pass
   for it, unless the person asked for a build from source.

Then check, and tell the person plainly what is missing instead of working around it:

| Check | Command | Must show |
|---|---|---|
| Processor (path A) | `docker info --format '{{.Architecture}}'` | `x86_64` (or `amd64`). On `aarch64`/`arm64`: no published image; use path B on Linux, or stop |
| Docker runs and you may use it (path A) | `docker info >/dev/null && echo ok` | `ok`. "permission denied": the user is not in the `docker` group; "Cannot connect": Docker is not running |
| Compose (path A) | `docker compose version` | a version. Podman: `podman compose version`, and use `podman` for `docker` below |
| Operating system (path B) | `uname -s` | `Linux`. On macOS and Windows use path A |
| Port 8080 free, Linux | `ss -ltn 'sport = :8080' \| tail -n +2` | nothing |
| Port 8080 free, macOS | `lsof -nP -iTCP:8080 -sTCP:LISTEN` | nothing |
| Port 8080 free, Windows (PowerShell) | `Get-NetTCPConnection -LocalPort 8080 -State Listen -ErrorAction SilentlyContinue` | nothing |

If the port is taken, pick another free one (for example 8090) and use it everywhere below.

Facts that hold for both paths:

- A new server starts at a **setup screen** and prints a one-time **setup code** in its log.
  The person finishes setup in the browser and chooses the administrator password there. Do
  not choose it for them unless they ask you to ([section 6](#6-without-the-setup-screen)).
- The data must be on a local disk, never a network share. Path A keeps it in a Docker volume,
  which is local; do not change that to a folder on a network share.
- Nothing needs to be configured before the first start. Do not write a config file.

## 2. Path A: Docker (Linux, macOS, Windows)

```bash
mkdir simmer && cd simmer
curl -fsSLO https://raw.githubusercontent.com/kopper42/simmer/v0.1.0-rc.10/deploy/compose/single/compose.yaml
```

On Windows PowerShell the download is
`Invoke-WebRequest https://raw.githubusercontent.com/kopper42/simmer/v0.1.0-rc.10/deploy/compose/single/compose.yaml -OutFile compose.yaml`.

Choices go into a file `.env` in the same directory, never into `compose.yaml`:

- Another port: a line `SIMMER_PORT=8090`.
- The home network: a line `SIMMER_LISTEN_ADDRESS=0.0.0.0`.
- This computer only: nothing (the default).

Start it and read the setup code:

```bash
docker compose up -d
docker compose logs simmer | grep -o 'setup code: [A-Z0-9-]*' | tail -n 1
```

Run every later command for this installation in this directory: compose finds the
installation by the directory's name. The data lives in the Docker volume `simmer_simmer-data`
(`<directory name>_simmer-data`).

## 3. Path B: from source (Linux)

Install what the build needs. This is the only step that uses root; ask before you run it.

| System | Command |
|---|---|
| Arch, Omarchy | `sudo pacman -S --needed rust base-devel pkgconf openssl git` |
| Debian, Ubuntu | `sudo apt update && sudo apt install -y build-essential pkg-config libssl-dev git curl`, then Rust from rustup (the distribution's Rust may be too old): `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \| sh -s -- -y && . "$HOME/.cargo/env"` |
| Fedora | `sudo dnf install rust cargo gcc pkgconf-pkg-config openssl-devel git` |

Rust must be a current stable release (the project is built with 1.100; `rustc --version`).
git should be 2.37 or newer (`git --version`; Ubuntu 22.04 has 2.34): an older git works, but the
server then refuses the import from an https:// git address. Tell the owner if it is older.
If you are root already (a new container or virtual machine with no other user), leave out
`sudo`. The build has been done with 4 GB of memory and used about 4 GB of disk; it took ten minutes
on four cores.

```bash
git clone --branch v0.1.0-rc.10 https://github.com/kopper42/simmer.git simmer && cd simmer
cargo build --release                                 # a few minutes; the result is target/release/simmer
```

Run it as a service of the person's own user (no root). Set `BIND` from the answer to
question 1: `127.0.0.1:8080` for this computer only, `0.0.0.0:8080` for the home network
(with another port if 8080 was taken).

```bash
BIND=127.0.0.1:8080
mkdir -p ~/.config/systemd/user
cat > ~/.config/systemd/user/simmer.service <<EOF
[Unit]
Description=Simmer: recipe server

[Service]
ExecStart=$PWD/target/release/simmer serve
Environment=SIMMER_BIND=$BIND
Restart=on-failure
RestartSec=3
TimeoutStopSec=20

[Install]
WantedBy=default.target
EOF
systemctl --user daemon-reload && systemctl --user enable --now simmer
loginctl enable-linger "$USER"                        # keeps it running when they are logged out
journalctl --user -u simmer | grep -o 'setup code: [A-Z0-9-]*' | tail -n 1
```

- The data lives in `~/.local/share/simmer` (or `$XDG_DATA_HOME/simmer`).
- The binary must stay where it was built, or change `ExecStart` to where you move it.

**On a machine that has only root** (a new container or virtual machine: `whoami` says `root`
and `systemctl --user status` fails with "Failed to connect to user scope bus"), there is no
user to run a user service for. Install the system service instead, with a user of its own.
Tell the person that this is what you are doing; it needs no further question. From the clone:

```bash
useradd --system --home-dir /var/lib/simmer --create-home --shell /usr/sbin/nologin simmer
install -m 755 target/release/simmer /usr/local/bin/simmer
install -m 644 deploy/simmer.service /etc/systemd/system/simmer.service
install -d -m 755 /etc/simmer && install -m 600 /dev/null /etc/simmer/env
# for "this computer only" (question 1); leave the line out for the home network on port 8080
echo 'SIMMER_BIND=127.0.0.1:8080' >> /etc/simmer/env
systemctl daemon-reload && systemctl enable --now simmer
journalctl -u simmer | grep -o 'setup code: [A-Z0-9-]*' | tail -n 1
```

- The data lives in `/var/lib/simmer`, and the service starts with the machine.
- Wherever a later section says `systemctl --user` or `journalctl --user`, leave out `--user`.

## 4. Check that it works

```bash
curl -s -o /dev/null -w '%{http_code}\n' http://localhost:8080/ready    # your port
curl -s http://localhost:8080/ready
```

| Answer | Meaning |
|---|---|
| status `503`, body contains `"setup_required":true` | Running, waiting at the setup screen. This is success for a new install. Hand over now. |
| status `200` | Running and set up. |
| no answer, or another status | Not running or not healthy. Read the log (`docker compose logs simmer`, or `journalctl --user -u simmer`) and look in [section 8](#8-common-problems). |

For the home network, also check from the machine itself with its network address instead of
`localhost` (`hostname -I` on Linux shows it), since that is the address the person will use.

## 5. Hand over

Tell the person:

1. **The address to open.**
   - This computer only, same machine: `http://localhost:8080` (your port).
   - Home network: `http://<the machine's address>:8080`.
   - This computer only, but the machine is one you reached over SSH: `localhost` there is not
     the person's computer. Give them this command to run **on their own computer**, and keep it
     running while they use Simmer: `ssh -N -L 8080:localhost:8080 <user>@<the machine>`; then
     they open `http://localhost:8080` on their own computer. If they would rather reach it
     directly, go back to question 1 and choose the home network.
2. **The setup code**, and that a restart of the server makes a new one (read it again then).
3. That the setup screen asks for an administrator password on one page, that every default
   on it is fine, and that "More options" has the rest (who may do what, AI).

**After they finish setup**, check once more: `/ready` answers `200`. Then check that it
survives a restart: `docker compose restart simmer` (path B: `systemctl --user restart simmer`),
wait a few seconds, and `/ready` answers `200` again, not `503`. A `503` with
`setup_required` after a restart means the data was not kept: stop and tell the person.

## 6. Without the setup screen

Only if the person asks for an install with no questions. The server then starts with the
defaults: reading is open, changes need a login, AI features and MCP are off.

- Path A: make a `compose.override.yaml` beside `compose.yaml`, then start it:
  ```yaml
  services:
    simmer:
      environment:
        SIMMER_SETUP: skip
  ```
- Path B: add `Environment=SIMMER_SETUP=skip` under `[Service]`.

Then set the administrator's password. The account is named `admin`; the password is read
from standard input and needs at least 8 characters. Ask the person for it; do not invent
one and do not print it.

```bash
docker compose exec -T simmer simmer set-admin-password < password-file       # path A
target/release/simmer set-admin-password < password-file                       # path B
rm password-file
```

The command must run with the same settings as the server (the same user, variables and
`--data-dir`). On a host where Simmer was installed as a system service from a release, that
is `sudo simmer-admin set-admin-password`.

Instead of the command, the password can be in a file that the server reads at its start:
set `SIMMER_ADMIN_PASSWORD_FILE` to the path of a file only the server's user can read. The
server makes the account `admin` from it once and never changes the account afterwards.
There is no variable that holds the password itself.

## 7. Retrying, upgrading, uninstalling

- **A failed first start** can be retried with `docker compose up -d` (path B:
  `systemctl --user restart simmer`). Never remove volumes or the data directory to retry:
  `docker compose down -v` deletes everything the server has stored. If you believe a fresh
  start is needed, ask the person first and say that it deletes their data.
- **Upgrade:** [INSTALL.md, section 5](INSTALL.md#5-upgrading). The data stays.
- **Backups:** [INSTALL.md, section 4](INSTALL.md#4-backing-up-and-restoring).
- **Uninstall, path A:** `docker compose down` in the installation's directory. The volume, and
  with it the recipes, stays. Deleting it is a separate step, only when the person asks for it:
  `docker compose down -v`.
- **Uninstall, path B:** `systemctl --user disable --now simmer`, then remove the unit file. The
  recipes stay in the data directory.
- Every setting: [SETTINGS.md](SETTINGS.md). Print what the server understood:
  `docker compose exec simmer simmer check-config`.
- Connect an AI assistant to the recipes (MCP): [MCP.md](MCP.md).

## 8. Common problems

| Sign | Cause and fix |
|---|---|
| `port is already allocated`, `Address already in use` | Another program has the port. Choose another port as above. |
| `no matching manifest for linux/arm64` | The machine is arm64; no image is published for it. Path B on Linux, or stop. |
| `permission denied while trying to connect to the Docker daemon` | The user may not use Docker. Tell the person; do not use `sudo docker` without asking. |
| The container stops at once and the log names `/data` | The data folder belongs to another user. Use the named volume, or set `user:` in a `compose.override.yaml` to the folder's owner. |
| `Read-only file system` from a command run in the container | The compose example runs the container read-only: only `/data` and `/tmp` are writable. Put files there; do not switch it off. |
| `cargo build` fails on `openssl-sys` | The OpenSSL headers or `pkg-config` are missing. Install the packages in the table. |
| `cargo build` says the Rust version is too old | Install a current Rust from <https://rustup.rs>. |
| The setup code is refused | The server was restarted and made a new code. Read the log again. |
