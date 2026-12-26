#!/usr/bin/env python3
"""Drill the compose installation with the commands of docs/INSTALL.md, on disposable data.

Scenarios (each for --backend sqlite or postgres):

  backup   install, make a recipe with a picture, a second account, a shopping list and a
           staple; take the full backup of INSTALL.md section 4; delete the installation with
           its volumes; restore into a new installation; check that all of it came back,
           history included.
  project  the recovery shell of INSTALL.md section 5 sees the installation's data when it is
           given the installation's project (a custom -p too), and says STOP when run with the
           wrong one; the docker run form (--volumes-from) sees its data.
  upgrade  install --baseline-image, fill it, upgrade to --image as INSTALL.md section 5 says,
           then go back a version as INSTALL.md says and upgrade once more. What going back
           must look like depends on whether the upgrade changed the database, which the drill
           reads from the database itself (the last migration applied, before and after):
           changed    the automatic SQLite copy is there (PostgreSQL: the documented dump), the
                      older image refuses the newer database, the documented commands put the
                      copy back, and what was saved after the upgrade is lost as documented;
           unchanged  the older image starts on the same data ("If it starts, you are done")
                      and nothing is lost, in either direction.
           When the baseline has the meal plan, the drill turns it on and plans a meal with
           two leftovers, a note and a removed entry, and checks after the upgrade that every
           entry is there with its day, place and kind, that every leftovers entry still names
           its meal (SQLite makes the plan's table again in migration 13), and that the
           removed entry can still be brought back.

Everything runs under a project name starting with "drill-" in a temporary directory, with
ports on 127.0.0.1 only, and is removed at the end unless --keep is given. Needs docker with
the compose plugin, and python3. Never point it at a real installation.

Usage: scripts/compose-drill.py --image IMAGE [--baseline-image IMAGE] --backend sqlite|postgres
                                --scenario backup|project|upgrade [--keep]
Exit status: 0 when every check passed, 1 when one failed, 2 for a usage or setup error.
"""
import argparse
import base64
import http.cookiejar
import io
import json
import os
import pathlib
import shutil
import socket
import sqlite3
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.error
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parent.parent
PASSWORD = "drill-password-1"
COOK_PASSWORD = "cook-password-1"
# 1x1 PNG
PNG = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=="
)

failures = []
created_projects = []  # (directory, project name or None)


def log(msg):
    print(msg, flush=True)


def check(ok, what):
    log(("  ok    " if ok else "  FAIL  ") + what)
    if not ok:
        failures.append(what)
    return ok


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


class Install:
    """One compose installation in its own directory."""

    def __init__(self, work, name, backend, image, project=None):
        self.dir = work / name
        self.dir.mkdir()
        self.backend = backend
        self.project = project
        self.port = free_port()
        example = "single" if backend == "sqlite" else "postgres"
        shutil.copy(ROOT / "deploy/compose" / example / "compose.yaml", self.dir / "compose.yaml")
        self.set_image(image)
        if backend == "postgres":
            sec = self.dir / "secrets"
            sec.mkdir(mode=0o700)
            pw = os.urandom(12).hex()
            (sec / "postgres-password").write_text(pw)
            (sec / "database-url").write_text(f"postgres://simmer:{pw}@db:5432/simmer")
            for f in sec.iterdir():
                f.chmod(0o644)
        # Shopping lists are off by default; switched on the way INSTALL.md section 1 says
        # changes are made, in a compose.override.yaml.
        (self.dir / "compose.override.yaml").write_text(
            "services:\n  simmer:\n    environment:\n      SIMMER_SHOPPING_ENABLED: \"true\"\n")
        created_projects.append((self.dir, project))
        self.url = f"http://127.0.0.1:{self.port}"
        self.jar = None
        self.csrf = None

    def set_image(self, image):
        self.image = image
        (self.dir / ".env").write_text(f"SIMMER_IMAGE={image}\nSIMMER_PORT={self.port if hasattr(self, 'port') else 0}\n")

    def dc(self, *args, input=None, check_rc=True, project=None, capture=True, timeout=600):
        proj = project if project is not None else self.project
        cmd = ["docker", "compose"] + (["-p", proj] if proj else []) + list(args)
        r = subprocess.run(cmd, cwd=self.dir, input=input, capture_output=capture, timeout=timeout)
        if check_rc and r.returncode != 0:
            raise RuntimeError(f"{' '.join(cmd)} failed ({r.returncode}):\n{r.stderr.decode(errors='replace')[-2000:]}")
        return r

    # --- HTTP ---------------------------------------------------------------------------
    def request(self, method, path, body=None, raw=False, headers=None):
        data = None
        h = dict(headers or {})
        if body is not None:
            data = json.dumps(body).encode()
            h["content-type"] = "application/json"
        if self.csrf and method not in ("GET", "HEAD"):
            h["X-CSRF-Token"] = self.csrf
        req = urllib.request.Request(self.url + path, data=data, method=method, headers=h)
        opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(self.jar)) if self.jar is not None else urllib.request.build_opener()
        try:
            with opener.open(req, timeout=30) as resp:
                content = resp.read()
                return resp.status, (content if raw else (json.loads(content) if content else None))
        except urllib.error.HTTPError as e:
            content = e.read()
            try:
                return e.code, json.loads(content)
            except ValueError:
                return e.code, content

    def status(self, path):
        try:
            with urllib.request.urlopen(self.url + path, timeout=3) as r:
                return r.status
        except urllib.error.HTTPError as e:
            return e.code
        except Exception:
            return None

    def wait_status(self, want, path="/ready", secs=180):
        end = time.time() + secs
        while time.time() < end:
            if self.status(path) in want:
                return True
            time.sleep(1)
        return False

    def finish_setup(self):
        if not self.wait_status({503}):
            return False
        code = None
        for _ in range(60):
            logs = self.dc("logs", "simmer").stdout.decode(errors="replace")
            codes = [l.split("setup code:")[1].split()[0] for l in logs.splitlines() if "setup code:" in l]
            if codes:
                code = codes[-1]
                break
            time.sleep(1)
        if not code:
            return False
        st, _ = self.request("POST", "/api/setup/finish", {"admin_password": PASSWORD}, headers={"X-Setup-Code": code})
        return st == 200 and self.wait_status({200})

    def login(self, uid="admin", pw=PASSWORD):
        self.jar = http.cookiejar.CookieJar()
        self.csrf = None
        st, body = self.request("POST", "/api/login", {"uid": uid, "password": pw})
        if st == 200:
            self.csrf = body.get("csrf")
        return st

    # --- content ------------------------------------------------------------------------
    def add_recipe(self, title, with_picture=False):
        front = f"title: {title}\n"
        if with_picture:
            st, img = self.request("POST", "/api/images", {"media_type": "image/png", "data": base64.b64encode(PNG).decode()})
            if st not in (200, 201):
                raise RuntimeError(f"picture upload: {st} {img}")
            front += f"image: {img['path']}\n"
        st, body = self.request("POST", "/api/recipes", {"cook": f"---\n{front}---\n\nMix @flour{{100%g}} with @water{{60%ml}}.\n"})
        if st not in (200, 201):
            raise RuntimeError(f"save recipe: {st} {body}")
        return body

    def add_account(self, name, pw):
        st, body = self.request("POST", "/api/accounts", {"name": name, "password": pw, "role": "user"})
        if st != 201:
            raise RuntimeError(f"add account: {st} {body}")

    def add_shopping(self):
        st, lists = self.request("GET", "/api/shopping/lists")
        if st != 200:
            raise RuntimeError(f"shopping lists: {st} {lists}")
        lid = lists["default_id"]
        st, body = self.request("POST", f"/api/shopping/lists/{lid}/items", {"text": "2 lemons\npaper towels"})
        if st not in (200, 201):
            raise RuntimeError(f"shopping items: {st} {body}")
        st, body = self.request("PUT", "/api/shopping/staples/salt", {})
        if st not in (200, 201):
            raise RuntimeError(f"staple: {st} {body}")

    PLAN_FROM, PLAN_TO = "2026-12-21", "2026-12-27"

    def add_meal_plan(self):
        """Turn the meal plan on and plan a meal, its leftovers on two days, a note between
        them and an entry that is then removed. False when the version has no meal plan."""
        st, _ = self.request("PUT", "/api/settings", {"set": {"meal_plan.enabled": True}})
        if st != 200:
            return False
        st, r = self.request("GET", "/api/recipes?limit=1")
        items = (r.get("items") or r.get("recipes") or []) if isinstance(r, dict) else []
        if st != 200 or not items:
            raise RuntimeError(f"meal plan: no recipe to plan: {st} {r}")
        def add(body):
            st, b = self.request("POST", "/api/meal-plan/entries", body)
            if st != 201:
                raise RuntimeError(f"meal plan: add {body}: {st} {b}")
            return b["entry"]["id"]
        meal = add({"day": "2026-12-21", "recipe": items[0]["id"]})
        add({"day": "2026-12-21", "leftover_of": meal})
        add({"day": "2026-12-22", "note": "Out"})
        add({"day": "2026-12-23", "leftover_of": meal})
        gone = add({"day": "2026-12-22", "note": "Removed"})
        st, b = self.request("DELETE", f"/api/meal-plan/entries/{gone}")
        if st != 200:
            raise RuntimeError(f"meal plan: remove: {st} {b}")
        return gone

    def meal_plan(self):
        """Every entry of the drill's week: (id, day, position, kind, leftover_of)."""
        st, b = self.request("GET", f"/api/meal-plan?from={self.PLAN_FROM}&to={self.PLAN_TO}")
        if st != 200:
            return f"status {st}"
        return sorted((e["id"], e["day"], e["position"], e["kind"], e.get("leftover_of")) for e in b["entries"])

    def snapshot(self, shopping=True):
        """What the drill compares: titles, pictures served, accounts, shopping, history length."""
        snap = {}
        st, body = self.request("GET", "/api/recipes?limit=200")
        items = (body.get("items") or body.get("recipes") or []) if isinstance(body, dict) else []
        snap["titles"] = sorted(i.get("title") for i in items)
        pics = []
        for i in items:
            st, r = self.request("GET", f"/api/recipes/{i['id']}")
            img = (r or {}).get("image") if isinstance(r, dict) else None
            if img:
                path = img if isinstance(img, str) else img.get("path") or img.get("url")
                if not path.startswith("/"):
                    path = "/" + path
                pics.append(self.request("GET", path, raw=True)[0])
        snap["pictures_served"] = pics
        st, body = self.request("GET", "/api/accounts")
        snap["accounts"] = sorted(a["name"] for a in (body or {}).get("accounts", [])) if st == 200 else f"status {st}"
        if shopping:
            st, lists = self.request("GET", "/api/shopping/lists")
            lines = []
            if st == 200:
                st2, lst = self.request("GET", f"/api/shopping/lists/{lists['default_id']}")
                for it in (lst or {}).get("items", []):
                    lines.append(it.get("text") or it.get("name") or it.get("food_key"))
            snap["shopping_lines"] = sorted(str(l) for l in lines)
            st, body = self.request("GET", "/api/shopping/staples")
            snap["staples"] = sorted(s["name"] for s in (body or {}).get("staples", [])) if st == 200 else f"status {st}"
        r = self.dc("exec", "-T", "simmer", "git", "-C", "/data/recipes.git", "rev-list", "--count", "HEAD", check_rc=False)
        snap["history_commits"] = r.stdout.decode().strip() if r.returncode == 0 else "none"
        return snap

    def schema_version(self):
        """The last migration applied to the installation's database. Read from the database,
        not asked of the server, so that the drill knows by itself whether an upgrade changed
        the database."""
        query = "SELECT coalesce(max(version), 0) FROM _sqlx_migrations"
        if self.backend == "postgres":
            r = self.dc("exec", "-T", "db", "psql", "-U", "simmer", "-d", "simmer", "-Atc", query)
            return int(r.stdout.decode().strip())
        # SQLite: read a copy of the file and its write-ahead log, taken out of the running
        # container. A copy made in the middle of a write can be unreadable: try again.
        last = None
        for _ in range(5):
            r = self.dc("exec", "-T", "simmer", "sh", "-c",
                        "cd /data && tar cf - simmer.db simmer.db-wal simmer.db-shm 2>/dev/null", check_rc=False)
            with tempfile.TemporaryDirectory(prefix="simmer-drill-db-") as d:
                try:
                    with tarfile.open(fileobj=io.BytesIO(r.stdout)) as t:
                        t.extractall(d, filter="data")
                    con = sqlite3.connect(os.path.join(d, "simmer.db"))
                    try:
                        return int(con.execute(query).fetchone()[0])
                    finally:
                        con.close()
                except (tarfile.TarError, sqlite3.Error, OSError) as e:
                    last = e
            time.sleep(1)
        raise RuntimeError(f"could not read the database version from /data/simmer.db: {last}")

    def down(self):
        self.dc("down", "-v", "--remove-orphans", check_rc=False)


def scenario_backup(work, args):
    a = Install(work, f"drill-{args.backend}-a", args.backend, args.image)
    log(f"install A in {a.dir}")
    a.dc("up", "-d")
    check(a.finish_setup(), "A: setup finished, /ready 200")
    check(a.login() == 200, "A: administrator logs in")
    a.add_recipe("Drill bread", with_picture=True)
    a.add_recipe("Drill soup")
    a.add_account("cook", COOK_PASSWORD)
    a.add_shopping()
    s1 = a.snapshot()
    log(f"  before: {s1}")
    check(s1["pictures_served"] == [200], "A: the picture is served")
    check("cook" in s1["accounts"], "A: the second account exists")
    check(len(s1["shopping_lines"]) >= 2 and "salt" in [x.lower() for x in s1["staples"]], "A: shopping lines and the staple exist")

    log("full backup (INSTALL.md section 4)")
    data_tar = work / "simmer-data.tar.gz"
    db_dump = work / "simmer-db.dump"
    if args.backend == "postgres":
        with open(db_dump, "wb") as f:
            r = subprocess.run(["docker", "compose", "exec", "-T", "db", "pg_dump", "-U", "simmer", "-Fc", "simmer"], cwd=a.dir, stdout=f, stderr=subprocess.PIPE)
        check(r.returncode == 0 and db_dump.stat().st_size > 0, "pg_dump wrote a dump")
        shutil.copytree(a.dir / "secrets", work / "secrets-copy")
    a.dc("stop", "simmer")
    with open(data_tar, "wb") as f:
        r = subprocess.run(["docker", "compose", "run", "--rm", "--no-deps", "-T", "--entrypoint", "tar", "simmer", "czf", "-", "-C", "/data", "."],
                           cwd=a.dir, stdout=f, stderr=subprocess.PIPE)
    err = r.stderr.decode(errors="replace")
    check(r.returncode == 0 and data_tar.stat().st_size > 1000, "the volume was written to a file")
    check("Creat" not in err or "olume" not in err, "the backup made no new volume")
    a.dc("start", "simmer")
    check(a.wait_status({200}), "A: starts again after the backup")

    log("losing A completely (down -v, directory removed)")
    a.down()
    shutil.rmtree(a.dir)

    b = Install(work, f"drill-{args.backend}-b", args.backend, args.image)
    log(f"restore into new installation B in {b.dir}")
    if args.backend == "postgres":
        shutil.rmtree(b.dir / "secrets")
        shutil.copytree(work / "secrets-copy", b.dir / "secrets")
        b.dc("up", "-d", "--wait", "db")
        with open(db_dump, "rb") as f:
            r = subprocess.run(["docker", "compose", "exec", "-T", "db", "pg_restore", "-U", "simmer", "-d", "simmer", "--no-owner"], cwd=b.dir, stdin=f, capture_output=True)
        check(r.returncode == 0, "pg_restore loaded the dump" + ("" if r.returncode == 0 else ": " + r.stderr.decode(errors="replace")[-500:]))
    with open(data_tar, "rb") as f:
        r = subprocess.run(["docker", "compose", "run", "--rm", "--no-deps", "-T", "--entrypoint", "tar", "simmer", "xzf", "-", "-C", "/data"], cwd=b.dir, stdin=f, capture_output=True)
    check(r.returncode == 0, "the volume was restored" + ("" if r.returncode == 0 else ": " + r.stderr.decode(errors="replace")[-500:]))
    b.dc("up", "-d")
    check(b.wait_status({200}), "B: starts without the setup screen (/ready 200)")
    check(b.login() == 200, "B: the administrator's password still works")
    s2 = b.snapshot()
    log(f"  after:  {s2}")
    for k in s1:
        check(s1[k] == s2[k], f"B: {k} the same as before the loss")
    check(b.login("cook", COOK_PASSWORD) == 200, "B: the second account logs in")
    b.down()


def scenario_project(work, args):
    p = Install(work, f"drill-{args.backend}-p", args.backend, args.image, project=f"drill-custom-{args.backend}")
    log(f"install with -p {p.project} in {p.dir}")
    p.dc("up", "-d")
    check(p.finish_setup(), "setup finished")
    p.dc("stop", "simmer")
    guard = 'cd /data; [ -f simmer.db ] || echo "STOP: no simmer.db here."; ls'
    r = p.dc("run", "--rm", "--no-deps", "-T", "--entrypoint", "sh", "simmer", "-c", guard)
    out = r.stdout.decode()
    if args.backend == "sqlite":
        check("STOP" not in out and "simmer.db" in out, "the recovery shell with the installation's -p sees simmer.db")
    else:
        check("recipes.git" in out, "the recovery shell with the installation's -p sees recipes.git")
    wrong = "drill-wrong-" + args.backend
    r = p.dc("run", "--rm", "--no-deps", "-T", "--entrypoint", "sh", "simmer", "-c", guard, project=wrong, check_rc=False)
    out, err = r.stdout.decode(), r.stderr.decode(errors="replace")
    log("  compose said with the wrong project: " + " | ".join(l.strip() for l in err.splitlines() if l.strip())[:400])
    check("STOP" in out, "the recovery shell with the wrong project says STOP")
    check("olume" in err, "compose says that it made a volume when the project is wrong")
    p.dc("down", "-v", project=wrong, check_rc=False)
    created_projects.append((p.dir, wrong))
    p.down()

    if args.backend == "sqlite":
        name = "drill-run-" + str(os.getpid())
        vol = name + "-data"
        port = free_port()
        subprocess.run(["docker", "run", "-d", "--name", name, "-p", f"127.0.0.1:{port}:8080", "-v", f"{vol}:/data", args.image], check=True, capture_output=True)
        try:
            ok = False
            for _ in range(90):
                try:
                    with urllib.request.urlopen(f"http://127.0.0.1:{port}/ready", timeout=2):
                        pass
                except urllib.error.HTTPError as e:
                    if e.code == 503:
                        ok = True
                        break
                except Exception:
                    pass
                time.sleep(1)
            subprocess.run(["docker", "exec", name, "sh", "-c", "echo drill > /data/drill-marker"], check=True, capture_output=True)
            subprocess.run(["docker", "stop", name], check=True, capture_output=True)
            r = subprocess.run(["docker", "run", "--rm", "--volumes-from", name, "--entrypoint", "sh", args.image, "-c", "ls -A /data"], capture_output=True)
            check(ok and "drill-marker" in r.stdout.decode(), "docker run: --volumes-from sees the container's data")
        finally:
            subprocess.run(["docker", "rm", "-f", name], capture_output=True)
            subprocess.run(["docker", "volume", "rm", "-f", vol], capture_output=True)


def scenario_upgrade(work, args):
    if not args.baseline_image:
        sys.exit("compose-drill: --scenario upgrade needs --baseline-image")
    u = Install(work, f"drill-{args.backend}-u", args.backend, args.baseline_image)
    log(f"install the baseline {args.baseline_image} in {u.dir}")
    u.dc("up", "-d")
    check(u.finish_setup(), "baseline: setup finished")
    check(u.login() == 200, "baseline: administrator logs in")
    u.add_recipe("Old bread", with_picture=True)
    u.add_account("cook", COOK_PASSWORD)
    removed_entry = u.add_meal_plan()
    plan0 = u.meal_plan() if removed_entry else None
    if removed_entry:
        check(len(plan0) == 4 and sum(1 for e in plan0 if e[4]) == 2, f"baseline: a meal plan with two leftovers ({plan0})")
    else:
        log("  baseline: no meal plan in this version; the plan is not drilled")
    s0 = u.snapshot(shopping=False)
    v0 = u.schema_version()
    log(f"  baseline: {s0}, database version {v0}")

    dump = work / "simmer-before-upgrade.dump"
    if args.backend == "postgres":
        with open(dump, "wb") as f:
            r = subprocess.run(["docker", "compose", "exec", "-T", "db", "pg_dump", "-U", "simmer", "-Fc", "simmer"], cwd=u.dir, stdout=f, stderr=subprocess.PIPE)
        check(r.returncode == 0 and dump.stat().st_size > 0, "dump before the upgrade (INSTALL.md section 5)")

    log(f"upgrade to {args.image}")
    u.set_image(args.image)
    u.dc("up", "-d")
    check(u.wait_status({200}), "upgraded: /ready 200")
    check(u.login() == 200, "upgraded: administrator logs in")
    s1 = u.snapshot(shopping=False)
    for k in s0:
        check(s0[k] == s1[k], f"upgraded: {k} kept")
    if removed_entry:
        plan1 = u.meal_plan()
        check(plan1 == plan0, f"upgraded: every plan entry kept with its day, place and kind, every leftovers entry with its meal ({plan1})")
        st, b = u.request("POST", f"/api/meal-plan/entries/{removed_entry}/restore")
        check(st == 200, f"upgraded: the removed plan entry can still be brought back ({st})")
    v1 = u.schema_version()
    check(v1 >= v0, f"upgraded: the database version did not go down ({v0} -> {v1})")
    changed = v1 > v0
    log(f"  the upgrade {'changed the database: version ' + str(v0) + ' -> ' + str(v1) if changed else 'did not change the database: version ' + str(v1) + ' in both'}")
    backups = []
    if args.backend == "sqlite" and changed:
        # No directory yet is an empty list here, and the check below says what is missing.
        backups = u.dc("exec", "-T", "simmer", "sh", "-c", "ls /data/backups/ 2>/dev/null || true").stdout.decode().split()
        check(any(b.startswith("simmer-") and b.endswith(f"-schema-{v0}.db") for b in backups),
              f"the upgrade copied the database of version {v0} first: {backups}")
    u.add_recipe("New bread")
    u.add_account("late", COOK_PASSWORD)
    u.add_shopping()

    if not changed:
        going_back_unchanged(u, args, v1)
        u.down()
        return

    log(f"going back to {args.baseline_image} without restoring: must refuse")
    u.set_image(args.baseline_image)
    u.dc("up", "-d")
    check(refuses(u), "the older version refuses the newer database with the documented message")
    check(u.status("/ready") != 200, "the older version does not serve the newer database")

    log("going back with the documented commands (INSTALL.md, Going back a version)")
    u.dc("stop", "simmer")
    if args.backend == "sqlite":
        copies = sorted(b for b in backups if b.endswith(f"-schema-{v0}.db"))
        if not copies:
            raise RuntimeError("no copy of the database from before the upgrade to put back")
        copy = copies[-1]
        script = (
            "set -e; cd /data; [ -f simmer.db ] || echo 'STOP: no simmer.db here.'; ls backups/; "
            "mv simmer.db simmer.db.newer; rm -f simmer.db-wal simmer.db-shm; "
            f"cp backups/{copy} simmer.db"
        )
        r = u.dc("run", "--rm", "--no-deps", "-T", "--entrypoint", "sh", "simmer", "-c", script, check_rc=False)
        check(r.returncode == 0 and "STOP" not in r.stdout.decode(), "the database copy was put back")
    else:
        u.dc("exec", "-T", "db", "dropdb", "-U", "simmer", "simmer")
        u.dc("exec", "-T", "db", "createdb", "-U", "simmer", "simmer")
        with open(dump, "rb") as f:
            r = subprocess.run(["docker", "compose", "exec", "-T", "db", "pg_restore", "-U", "simmer", "-d", "simmer", "--no-owner"],
                               cwd=u.dir, stdin=f, capture_output=True)
        check(r.returncode == 0, "the dump was put back into an empty database" + ("" if r.returncode == 0 else ": " + r.stderr.decode(errors="replace")[-800:]))
    u.dc("up", "-d")
    check(u.wait_status({200}), "the older version starts on the restored database")
    check(u.login() == 200, "after going back: administrator logs in")
    s2 = u.snapshot(shopping=False)
    log(f"  after going back: {s2}")
    check("New bread" in s2["titles"] and "Old bread" in s2["titles"], "after going back: recipes saved after the upgrade stayed (git)")
    check(s2["pictures_served"] == [200], "after going back: the picture is served")
    check("cook" in s2["accounts"] and "late" not in s2["accounts"], "after going back: older accounts kept, the account made after the upgrade lost (documented)")

    log(f"upgrading once more to {args.image}")
    u.set_image(args.image)
    u.dc("up", "-d")
    check(u.wait_status({200}), "upgraded again: /ready 200")
    check(u.login() == 200, "upgraded again: administrator logs in")
    s3 = u.snapshot()
    log(f"  upgraded again: {s3}")
    check("New bread" in s3["titles"], "upgraded again: recipes intact")
    check(s3.get("shopping_lines") == [] or "lemons" not in " ".join(s3.get("shopping_lines", [])), "upgraded again: shopping made after the first upgrade is gone (documented loss)")
    u.down()


def refuses(u, secs=60):
    """Whether the server says, within `secs`, that the database is newer than it understands."""
    for _ in range(secs):
        if "newer than this simmer binary understands" in u.dc("logs", "simmer").stdout.decode(errors="replace"):
            return True
        if u.status("/ready") == 200:
            return False
        time.sleep(1)
    return False


def going_back_unchanged(u, args, version):
    """The rest of the upgrade drill when the upgrade did not change the database: INSTALL.md,
    "Going back a version", step 1. The older version starts on the same data, nothing is put
    back, and nothing is lost in either direction."""
    log(f"going back to {args.baseline_image}: starts on the same data (INSTALL.md, Going back a version, step 1)")
    u.set_image(args.baseline_image)
    u.dc("up", "-d")
    check(u.wait_status({200}), "the older version starts on the unchanged database")
    check(not refuses(u, secs=1), "the older version does not refuse the database")
    check(u.login() == 200, "after going back: administrator logs in")
    s2 = u.snapshot(shopping=False)
    log(f"  after going back: {s2}")
    check("New bread" in s2["titles"] and "Old bread" in s2["titles"], "after going back: recipes saved before and after the upgrade are there")
    check(s2["pictures_served"] == [200], "after going back: the picture is served")
    check("cook" in s2["accounts"] and "late" in s2["accounts"], "after going back: accounts made before and after the upgrade kept")
    check(u.schema_version() == version, f"after going back: the database version is still {version}")

    log(f"upgrading once more to {args.image}")
    u.set_image(args.image)
    u.dc("up", "-d")
    check(u.wait_status({200}), "upgraded again: /ready 200")
    check(u.login() == 200, "upgraded again: administrator logs in")
    s3 = u.snapshot()
    log(f"  upgraded again: {s3}")
    check("New bread" in s3["titles"] and "Old bread" in s3["titles"], "upgraded again: recipes intact")
    check("cook" in s3["accounts"] and "late" in s3["accounts"], "upgraded again: accounts intact")
    check("lemons" in " ".join(s3.get("shopping_lines", [])), "upgraded again: the shopping list made after the first upgrade is still there")
    check("salt" in [str(x).lower() for x in s3.get("staples", []) if isinstance(s3.get("staples"), list)], "upgraded again: the staple made after the first upgrade is still there")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--image", required=True)
    ap.add_argument("--baseline-image")
    ap.add_argument("--backend", choices=["sqlite", "postgres"], required=True)
    ap.add_argument("--scenario", choices=["backup", "project", "upgrade"], required=True)
    ap.add_argument("--keep", action="store_true", help="keep the containers, volumes and directory")
    args = ap.parse_args()
    for img in filter(None, [args.image, args.baseline_image]):
        if subprocess.run(["docker", "image", "inspect", img], capture_output=True).returncode != 0:
            print(f"compose-drill: no image {img} here", file=sys.stderr)
            return 2
    work = pathlib.Path(tempfile.mkdtemp(prefix="simmer-drill-"))
    log(f"compose-drill: {args.scenario} on {args.backend}, image {args.image}, work {work}")
    try:
        {"backup": scenario_backup, "project": scenario_project, "upgrade": scenario_upgrade}[args.scenario](work, args)
    except Exception as e:  # a step that could not run is a failure, not a pass
        check(False, f"drill step failed: {e}")
    finally:
        if not args.keep:
            for d, proj in created_projects:
                if d.exists():
                    subprocess.run(["docker", "compose"] + (["-p", proj] if proj else []) + ["down", "-v", "--remove-orphans"], cwd=d, capture_output=True)
            shutil.rmtree(work, ignore_errors=True)
    log(f"compose-drill: {'PASS' if not failures else 'FAIL (' + str(len(failures)) + ')'}")
    for f in failures:
        log("  failed: " + f)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
