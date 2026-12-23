"""End-to-end check of a RUNNING simmer over its REST API.

Usage:
  python3 scripts/e2e_live.py --target URL --read-only
  E2E_USER=<name> E2E_PASSWORD=<password> python3 scripts/e2e_live.py --target URL --disposable-target HOST:PORT
        [--cleanup] [--import-dir SERVER_PATH] [--webhook-secret-file FILE]

There is no default target. --read-only sends only reads (health, readiness, search, recipe,
export, previews of unsaved text) and is safe against any server, production included. A write
run creates, edits, tags, imports and deletes test recipes (slugs and labels starting with
"e2e"), which become commits in the target's recipes repository: it needs --disposable-target
naming the same host:port as --target, and production hosts are refused (scripts/live_target.py).

A write run logs in like the web UI does (POST /api/login) and sends the session cookie and its
CSRF token with every write. The access token (MCP_TOKEN) is for /mcp only and is not used here.
From the environment:
  E2E_USER       a user that may log in to the target and may add, change and delete recipes
                 (with the default access settings: any user)
  E2E_PASSWORD   that user's password (or E2E_PASSWORD_FILE: a file holding it)
  E2E_ORIGIN     optional: the Origin sent with writes. Default: the scheme://host[:port] of
                 --target. Set it to the target's server.public_origin when that differs.
The run does not log out: a logout ends that user's sessions on every device.

Writes follow the current contract (docs/MCP.md, "Write contract"):
  - single-recipe updates and deletes carry the recipe's revision (expected_revision / If-Match),
  - writes carry an Idempotency-Key,
  - multi-file operations (imports, tag/category create/rename/merge/delete, ingredient
    rename/merge) are previewed first and executed with the preview_token.

Optional sections:
  --import-dir PATH          a directory on the server, inside IMPORT_ROOTS, holding .cook files
                             whose names start with e2e- (prepared by the operator); imported twice
  --webhook-secret-file FILE the target's webhook secret: sends signed synthetic webhooks
--cleanup deletes every recipe whose slug starts with "e2e" and the e2e labels, then exits.
"""
import hashlib
import hmac
import io
import json
import os
import re
import sys
import urllib.error
import urllib.parse
import urllib.request
import uuid
import zipfile

sys.dont_write_bytecode = True  # no __pycache__ next to the scripts
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from live_target import guard, parse_args  # noqa: E402


def extra_args(p):
    p.add_argument("--cleanup", action="store_true", help="delete the e2e test recipes and labels, then exit")
    p.add_argument("--import-dir", help="server-side directory inside IMPORT_ROOTS with e2e-*.cook files")
    p.add_argument("--webhook-secret-file", help="file holding the target's webhook secret")


ARGS = parse_args(__doc__.split("\n\n")[0], "base URL of the server, e.g. http://127.0.0.1:8080", extra_args)
BASE = ARGS.target.rstrip("/")
RO = ARGS.read_only
USER = os.environ.get("E2E_USER", "")
PASSWORD = os.environ.get("E2E_PASSWORD", "")
if not PASSWORD and os.environ.get("E2E_PASSWORD_FILE"):
    with open(os.environ["E2E_PASSWORD_FILE"], encoding="utf-8") as fh:
        PASSWORD = fh.read().rstrip("\r\n")
if not RO and not (USER and PASSWORD):
    sys.exit("a write run needs E2E_USER and E2E_PASSWORD (or E2E_PASSWORD_FILE) in the environment: "
             "a user of the target server. The access token is for /mcp only and does not work on the web API")
_u = urllib.parse.urlsplit(BASE)
ORIGIN = os.environ.get("E2E_ORIGIN", "").rstrip("/") or f"{_u.scheme}://{_u.netloc}"
SESSION = {}  # the headers of a logged-in request, filled by login()
fails = []
WRITE_METHODS = {"POST", "PUT", "DELETE", "PATCH"}
READ_POSTS = {"/api/recipes/preview"}  # POSTs that never write


def call(method, path, body=None, token=True, raw=False, headers=None, data=None):
    """One request. `token=True` (the default) sends the login session when there is one."""
    if method in WRITE_METHODS and path.split("?")[0] not in READ_POSTS:
        guard(RO, f"{method} {path}")
    h = dict(headers or {})
    if token and SESSION:
        h.update(SESSION)
    if body is not None:
        data = json.dumps(body).encode()
        h["Content-Type"] = "application/json"
    req = urllib.request.Request(BASE + path, data=data, method=method, headers=h)
    try:
        with urllib.request.urlopen(req, timeout=120) as r:
            b = r.read()
            return r.status, (b if raw else (json.loads(b) if b else None))
    except urllib.error.HTTPError as e:
        b = e.read()
        try:
            return e.code, json.loads(b)
        except Exception:
            return e.code, b


# the logged-in user has the administrator role (a folder on the server needs it)
IS_ADMIN = [False]


def login():
    """Log in as E2E_USER; later calls carry the session cookie, its CSRF token and the Origin."""
    data = json.dumps({"uid": USER, "password": PASSWORD}).encode()
    req = urllib.request.Request(BASE + "/api/login", data=data, method="POST",
                                 headers={"Content-Type": "application/json", "Origin": ORIGIN})
    try:
        with urllib.request.urlopen(req, timeout=60) as r:
            body = json.loads(r.read() or b"{}")
            cookies = r.headers.get_all("Set-Cookie") or []
    except urllib.error.HTTPError as e:
        sys.exit(f"login as {USER!r} failed: HTTP {e.code} {e.read()[:300]!r}")
    cookie = next((c.split(";")[0] for c in cookies if "_session=" in c.split(";")[0]), None)
    if not cookie or not body.get("csrf"):
        sys.exit(f"login as {USER!r} gave no session cookie or CSRF token")
    SESSION.update({"Cookie": cookie, "X-CSRF-Token": body["csrf"], "Origin": ORIGIN})
    IS_ADMIN[0] = bool(body.get("admin"))
    print(f"logged in as {body.get('uid')}" + (" (administrator)" if body.get("admin") else ""))


def check(name, cond, extra=""):
    print(("PASS " if cond else "FAIL ") + name + (" -- " + str(extra)[:300] if (not cond and extra) else ""))
    if not cond:
        fails.append(name)
    return cond


def key():
    return {"Idempotency-Key": "e2e-" + str(uuid.uuid4())}


def q(s):
    return urllib.parse.quote(s, safe="")


def rev_of(ref):
    st, d = call("GET", "/api/recipes/" + q(ref), token=False)
    return d["blob_sha"] if st == 200 else None


def bulk(method, path, body=None, name=None):
    """Preview, then execute with the token. Returns (preview, status, report)."""
    name = name or f"{method} {path}"
    sep = "&" if "?" in path else "?"
    in_query = method == "DELETE" or path.startswith("/api/import/upload")
    if in_query:
        st, pv = call(method, f"{path}{sep}preview=true", headers=None, data=body if isinstance(body, bytes) else None,
                      body=None if isinstance(body, bytes) or body is None else body)
    else:
        st, pv = call(method, path, dict(body or {}, preview=True))
    ok = check(f"{name}: preview", st == 200 and isinstance(pv, dict) and pv.get("preview") is True and pv.get("preview_token"), (st, pv))
    if not ok:
        return pv, st, pv
    tok = pv["preview_token"]
    if in_query:
        st, r = call(method, f"{path}{sep}preview_token={q(tok)}", headers=key(),
                     data=body if isinstance(body, bytes) else None, body=None if isinstance(body, bytes) or body is None else body)
    else:
        st, r = call(method, path, dict(body or {}, preview_token=tok), headers=key())
    return pv, st, r


def delete_recipe(ref, revision=None):
    revision = revision or rev_of(ref)
    return call("DELETE", f"/api/recipes/{q(ref)}?expected_revision={revision}", headers=key())


def cleanup():
    st, d = call("GET", "/api/recipes?limit=500", token=False)
    for r in d.get("recipes", []) if st == 200 else []:
        if r["slug"].startswith("e2e"):
            st2, x = delete_recipe(r["id"], r["blob_sha"])
            print("cleanup delete", r["slug"], st2, ((x or {}).get("commit") or "")[:8] if st2 == 200 else x)
    for kind in ("tags", "categories"):
        st, t = call("GET", f"/api/{kind}", token=False)
        for it in t.get("items", []) if st == 200 else []:
            if it["name"].lower().startswith("e2e"):
                _, st2, x = bulk("DELETE", f"/api/{kind}/{q(it['name'])}", name=f"cleanup {kind} {it['name']}")
                print("cleanup", kind, it["name"], st2)


def ids(query):
    st, d = call("GET", "/api/recipes?" + query, token=False)
    return [x["id"] for x in d["recipes"]] if st == 200 else d


# ------------------------------------------------------------------------------------------
# reads (also the whole --read-only run)
# ------------------------------------------------------------------------------------------
def reads():
    st, rd = call("GET", "/ready", token=False)
    st_h, hl = call("GET", "/health", token=False)
    check("/health 200 ok", st_h == 200 and hl.get("status") == "ok", (st_h, hl))
    check("/ready 200, ready, same commit as /health",
          st == 200 and rd.get("ready") is True and rd.get("commit") and rd.get("commit") == hl.get("commit"), (st, rd))
    if isinstance(rd, dict) and rd.get("status"):
        print("INFO /ready status:", rd.get("status"), "degraded:", rd.get("degraded"), "remote:", (rd.get("checks") or {}).get("remote"))
    st, v = call("GET", "/api/version", token=False)
    check("/api/version", st == 200 and v.get("version"), (st, v))
    st, s = call("GET", "/api/sync/status", token=False)
    check("/api/sync/status", st == 200 and "indexed_head" in s, (st, s))
    st, d = call("GET", "/api/recipes?limit=5", token=False)
    check("list recipes", st == 200 and isinstance(d.get("recipes"), list) and isinstance(d.get("total"), int), (st, d))
    first = (d.get("recipes") or [None])[0] if st == 200 else None
    if first:
        st, g = call("GET", "/api/recipes/" + q(first["id"]), token=False)
        check("get a recipe by id", st == 200 and g["id"] == first["id"] and g.get("blob_sha"), (st, g))
        st, g2 = call("GET", "/api/recipes/" + q(first["slug"]), token=False)
        check("get the same recipe by slug", st == 200 and g2["id"] == first["id"], (st, g2))
        st, cook = call("GET", f"/api/recipes/{q(first['id'])}/cook", token=False, raw=True)
        check("download the .cook file", st == 200 and isinstance(cook, bytes) and len(cook) > 0, (st, cook[:100] if isinstance(cook, bytes) else cook))
        st, _ = call("GET", f"/api/recipes/{q(first['id'])}/cook?normalize=true", token=False, raw=True)
        check("normalized .cook export", st == 200)
        word = (first.get("title") or "").split()[0] if first.get("title") else ""
        if word:
            check(f"search q={word}", first["id"] in ids("q=" + q(word) + "&limit=500"))
    st, pv = call("POST", "/api/recipes/preview", {"cook": ">> title: Preview only\n\nMix @flour{100%g} for ~{2%minutes}.\n"}, token=False)
    check("preview of unsaved text (writes nothing)", st == 200 and isinstance(pv, dict), (st, pv))
    for kind in ("tags", "categories", "ingredients"):
        st, t = call("GET", f"/api/{kind}", token=False)
        check(f"list {kind}", st == 200 and isinstance(t.get("items"), list), (st, t))
    st, ex = call("GET", "/api/export?format=json", token=False)
    check("export json", st == 200 and isinstance(ex.get("count"), int) and all("path" in f for f in ex["files"]), (st, ex if st != 200 else ""))
    st, zbytes = call("GET", "/api/export", token=False, raw=True)
    try:
        names = zipfile.ZipFile(io.BytesIO(zbytes)).namelist() if st == 200 else []
    except zipfile.BadZipFile:
        names = []
    check("export zip has every file", st == 200 and len(names) == ex.get("count"), (st, len(names)))
    st, m = call("POST", "/mcp", {"jsonrpc": "2.0", "id": 1, "method": "ping"}, token=False) if not RO else (401, None)
    if not RO:
        check("/mcp without token -> 401", st == 401, st)


reads()
if not RO:
    login()
    st, me = call("GET", "/api/me")
    can = (me or {}).get("can") or {}
    check("the login may add, change and delete recipes", st == 200 and all(can.get(k) for k in ("add", "modify", "remove")), (st, can))
if RO:
    print("\nread-only run; FAILS:", fails if fails else "none")
    sys.exit(1 if fails else 0)
if ARGS.cleanup:
    cleanup()
    sys.exit(0)

# ------------------------------------------------------------------------------------------
# writes (disposable target only)
# ------------------------------------------------------------------------------------------
cleanup()
S = "e2e-test-pancakes"
KEY = "e2e-" + str(uuid.uuid4())
st, r = call("POST", "/api/recipes", {"title": "E2E Test Pancakes", "description": "Fluffy test pancakes", "servings": 4, "prep_minutes": 10, "cook_minutes": 15,
              "tags": ["e2e", "e2e-test"], "categories": ["E2E Breakfast"], "slug": S,
              "steps": ["Whisk @e2e flour{200%g}, @e2e eggs{2} and @e2e milk{300%ml}(whole) in a #large bowl{}.",
                        {"section": "Cooking", "text": "Heat a #pan{} and cook each pancake for ~side{2%minutes}, then flip for ~{1%minute}."}]},
             headers={"Idempotency-Key": KEY})
check("create (structured) -> 201 saved_indexed", st == 201 and r["changed"] and r["commit"] and r["outcome"] == "saved_indexed" and r["operation_id"] == KEY, (st, r))
if st != 201:
    print("\nFAILS:", fails)
    sys.exit(1)
rev1, rid, commit1 = r["revision"], r["recipe"]["id"], r["commit"]
st, s = call("GET", "/api/sync/status", token=False)
check("create: commit is HEAD of the server clone", s.get("local_head") == commit1, s)
check("create: ingredients/cookware/timers derived", len(r["recipe"]["ingredients"]) == 3 and len(r["recipe"]["cookware"]) == 2 and len(r["recipe"]["timers"]) == 2 and r["recipe"]["timers"][0]["seconds"] == 120)
check("create: sections", [x["name"] for x in r["recipe"]["sections"]] == [None, "Cooking"])
st, r2 = call("POST", "/api/recipes", {"title": "E2E Test Pancakes", "slug": S, "steps": ["x"]}, headers=key())
check("create duplicate -> 409", st == 409, (st, r2))
st, again = call("POST", "/api/recipes", {"title": "E2E Test Pancakes", "description": "Fluffy test pancakes", "servings": 4, "prep_minutes": 10, "cook_minutes": 15,
                  "tags": ["e2e", "e2e-test"], "categories": ["E2E Breakfast"], "slug": S,
                  "steps": ["Whisk @e2e flour{200%g}, @e2e eggs{2} and @e2e milk{300%ml}(whole) in a #large bowl{}.",
                            {"section": "Cooking", "text": "Heat a #pan{} and cook each pancake for ~side{2%minutes}, then flip for ~{1%minute}."}]},
                 headers={"Idempotency-Key": KEY})
check("create replay with the same Idempotency-Key -> same commit, replayed", st in (200, 201) and again.get("replayed") is True and again.get("commit") == commit1, (st, again))
st, rr = call("GET", f"/api/operations/{q(KEY)}", token=False)
check("operation status: saved", st == 200 and rr["status"] == "saved" and rr["commit"] == commit1, (st, rr))
st, cook = call("GET", f"/api/recipes/{rid}/cook", token=False, raw=True)
check("cook export is valid .cook text", st == 200 and b"@e2e flour{200%g}" in cook and cook.startswith(b"---\n"), cook[:200])

# update
upd = {"title": "E2E Test Pancakes", "servings": 6, "tags": ["e2e", "e2e-test"], "categories": ["E2E Breakfast"],
       "steps": ["Whisk @e2e flour{300%g} and @e2e milk{450%ml} in a #large bowl{}.", "Cook ~{3%minutes} per side."]}
st, u0 = call("PUT", f"/api/recipes/{rid}", upd, headers=key())
check("update without a revision -> 428 revision_required", st == 428 and u0["error"]["code"] == "revision_required", (st, u0))
st, u0 = call("PUT", f"/api/recipes/{rid}", dict(upd, expected_revision="0" * 40), headers=key())
check("update with a stale revision -> 409 revision_mismatch", st == 409 and u0["error"]["reason"] == "revision_mismatch" and u0["error"]["current_revision"] == rev1, (st, u0))
st, u = call("PUT", f"/api/recipes/{rid}", dict(upd, expected_revision=rev1), headers=key())
check("update -> new commit", st == 200 and u["changed"] and u["commit"] != commit1 and u["recipe"]["servings"] == 6, (st, u))
check("update kept the fields it did not send", st == 200 and u["recipe"]["description"] == "Fluffy test pancakes" and u["recipe"]["prep_minutes"] == 10)
h = key()
h["If-Match"] = '"%s"' % u.get("revision")
st, u2 = call("PUT", f"/api/recipes/{rid}", upd, headers=h)
check("update identical (If-Match) -> no commit", st == 200 and u2["changed"] is False and u2["commit"] is None, (st, u2))

# search
check("search q=pancakes", rid in ids("q=pancakes"))
check("search tag=e2e", ids("tag=e2e") == [rid])
check("search category (case-insensitive)", ids("category=e2e%20breakfast") == [rid])
check("search ingredient", rid in ids("ingredient=E2E%20FLOUR"))

# single-recipe label edits (with the revision)
st, a = call("POST", f"/api/recipes/{rid}/tags", {"name": "e2e-one", "expected_revision": rev_of(rid)}, headers=key())
check("tag assign -> commit", st == 200 and a["changed"] and "e2e-one" in a["recipe"]["tags"], (st, a))
st, a = call("DELETE", f"/api/recipes/{rid}/tags/e2e-test?expected_revision={rev_of(rid)}", headers=key())
check("tag unassign", st == 200 and "e2e-test" not in a["recipe"]["tags"], (st, a))

# multi-file label operations: preview, then execute with the token
_, st, a = bulk("PUT", "/api/tags/e2e-one", {"new_name": "e2e-two"}, "tag rename")
check("tag rename -> commit", st == 200 and a["changed_recipes"] == 1 and a["commit"], (st, a))
check("renamed tag visible", ids("tag=e2e-two") == [rid] and ids("tag=e2e-one") == [])
_, st, a = bulk("POST", "/api/tags/merge", {"sources": ["e2e-two"], "target": "e2e"}, "tag merge")
check("tag merge", st == 200 and a["changed_recipes"] == 1, (st, a))
st, g = call("GET", f"/api/recipes/{rid}", token=False)
check("merge deduplicated", g["tags"].count("e2e") == 1 and "e2e-two" not in g["tags"], g["tags"])
_, st, a = bulk("POST", "/api/tags", {"name": "e2e-declared"}, "tag create (definition only)")
check("tag create (definitions file)", st == 200, (st, a))
_, st, a = bulk("DELETE", "/api/tags/e2e-declared", None, "tag delete")
check("tag delete (definition)", st == 200, (st, a))
_, st, a = bulk("POST", "/api/categories", {"name": "E2E Brunch", "recipes": [S]}, "category create with a recipe")
check("category create with recipe", st == 200, (st, a))
_, st, a = bulk("PUT", "/api/categories/E2E%20Brunch", {"new_name": "E2E Weekend"}, "category rename")
check("category rename", st == 200 and a["changed_recipes"] == 1, (st, a))
st, a = call("DELETE", f"/api/recipes/{rid}/categories/E2E%20Weekend?expected_revision={rev_of(rid)}", headers=key())
check("category unassign", st == 200 and "E2E Weekend" not in a["recipe"]["categories"], (st, a))
_, st, a = bulk("DELETE", "/api/categories/E2E%20Weekend", None, "category delete")
check("category delete (definition)", st == 200, (st, a))

# ingredients
_, st, a = bulk("POST", "/api/ingredients/rename", {"from": "e2e flour", "to": "e2e plain flour"}, "ingredient rename")
check("ingredient rename -> commit", st == 200 and a["changed_recipes"] == 1 and a["commit"], (st, a))
st, g = call("GET", f"/api/recipes/{rid}", token=False)
check("ingredient renamed in the file", "@e2e plain flour{300%g}" in g["cook_source"], g["cook_source"])
_, st, a = bulk("POST", "/api/ingredients/merge", {"sources": ["e2e plain flour"], "target": "e2e flour"}, "ingredient merge")
check("ingredient merge", st == 200 and a["changed_recipes"] == 1, (st, a))
st, a = call("POST", "/api/ingredients/rename", {"from": "e2e flour", "to": "x"}, headers=key())
check("multi-file operation without preview_token -> 428", st == 428, (st, a))

# imports
c1 = "---\ntitle: E2E Import One\ntags: [e2e-import]\n---\n\nMix @e2e flour{1%cup} with @water{1/2%cup}; rest ~{5%minutes}.\n"
c2 = ">> title: E2E Import Two\n\nBoil @e2e eggs{2} for ~{7%minutes}. -- soft\n\n> eat warm\n"
files = [{"name": "e2e-import-one.cook", "content": c1}, {"name": "e2e-import-two", "content": c2},
         {"name": "../evil.cook", "content": c2}, {"name": "empty.cook", "content": "  "}]
pv, st, imp = bulk("POST", "/api/import", {"files": files}, "import")
check("import: preview statuses equal the executed ones",
      isinstance(pv, dict) and [f["status"] for f in pv.get("files") or []] == [f["status"] for f in (imp or {}).get("files") or []], (pv, imp))
check("import: 2 created, 2 per-file errors, one commit", st == 200 and imp["created"] == 2 and imp["errors"] == 2 and imp["commit"], (st, imp))
pv, st, imp2 = bulk("POST", "/api/import", {"files": [{"name": "e2e-import-one.cook", "content": c1}]}, "import again")
check("import again: the file is already there (no commit)", st == 200 and imp2["commit"] is None and imp2["created"] == 0, (st, imp2))
bnd = "----e2eboundary"
parts = b""
for nm, text in [("e2e-upload-a.cook", "Fry @e2e onion{1} in #pan{} for ~{4%minutes}.\n"), ("e2e-upload-b.cook", "Bake @e2e bread{1} for ~{20%minutes}.\n")]:
    parts += (f'--{bnd}\r\nContent-Disposition: form-data; name="files"; filename="{nm}"\r\nContent-Type: text/plain\r\n\r\n{text}\r\n').encode()
parts += f"--{bnd}--\r\n".encode()
mh = {"Content-Type": f"multipart/form-data; boundary={bnd}"}
st, pv = call("POST", "/api/import/upload?preview=true", data=parts, headers=mh)
check("multipart upload: preview", st == 200 and pv.get("preview_token"), (st, pv))
st, up = call("POST", f"/api/import/upload?preview_token={q(pv.get('preview_token') or '')}", data=parts, headers=dict(mh, **key()))
check("multipart upload of 2 files in one commit", st == 200 and up["created"] == 2 and up["commit"], (st, up))
st, a = call("POST", "/api/import/dir", {"path": "/etc", "preview": True})
if IS_ADMIN[0]:
    check("import dir outside IMPORT_ROOTS -> 400", st == 400, (st, a))
else:
    check("import dir by a user who is no administrator -> 403", st == 403 and a.get("error", {}).get("group") == "admin", (st, a))
if ARGS.import_dir and not IS_ADMIN[0]:
    print("SKIP import of a server directory (E2E_USER is no administrator)")
elif ARGS.import_dir:
    _, st, di = bulk("POST", "/api/import/dir", {"path": ARGS.import_dir}, "import dir")
    check("import dir (one commit)", st == 200 and di["commit"] and not di["errors"], (st, di))
    _, st, di2 = bulk("POST", "/api/import/dir", {"path": ARGS.import_dir}, "import dir again")
    check("import dir again -> nothing new", st == 200 and di2["commit"] is None, (st, di2))
else:
    print("SKIP import of a server directory (no --import-dir)")

# round trip of the recipes this run created: normalized text re-imported gives the same model
st, d = call("GET", "/api/recipes?limit=500", token=False)
mine = [x for x in d["recipes"] if x["slug"].startswith("e2e-") and not x["slug"].startswith("e2e-rt-")]
rt_ok = True
for x in mine:
    slug = x["slug"]
    st, a = call("GET", f"/api/recipes/{q(slug)}", token=False)
    st2, norm = call("GET", f"/api/recipes/{q(slug)}/cook?normalize=true", token=False, raw=True)
    # without its `id` line: an import of a file whose id another recipe holds is a conflict
    text = "".join(l for l in norm.decode().splitlines(True) if not re.match(r"^(>>\s*)?id\s*:", l, re.I))
    _, st3, imp = bulk("POST", "/api/import", {"files": [{"name": f"e2e-rt-{slug}.cook", "content": text}]}, f"round trip import {slug}")
    if st3 == 200 and (imp.get("files") or [{}])[0].get("status") == "duplicate":
        st4, b = st, a  # the normalized text is the stored file: trivially the same recipe
    else:
        st4, b = call("GET", f"/api/recipes/e2e-rt-{q(slug)}", token=False)
    same = st == st2 == st3 == st4 == 200 and all(a[k] == b[k] for k in ("sections", "ingredients", "cookware", "timers"))
    if not same:
        rt_ok = False
        print("   round trip differs for", slug, (st, st2, st3, st4), (imp or {}).get("files"))
check(f"round trip (normalize -> re-import -> compare) for the {len(mine)} test recipes", rt_ok and len(mine) >= 4)

# webhook (synthetic, signed with the target's secret); after = 40 zeros is not a commit of ours
if ARGS.webhook_secret_file:
    secret = open(ARGS.webhook_secret_file, "rb").read().strip()
    st, s = call("GET", "/api/sync/status", token=False)
    full_name = s.get("repo_full_name") or os.environ.get("REPO_FULL_NAME", "alex/recipes")
    body = json.dumps({"ref": "refs/heads/main", "after": "0" * 40, "repository": {"full_name": full_name}}).encode()
    sig = hmac.new(secret, body, hashlib.sha256).hexdigest()
    st, w = call("POST", "/api/webhooks/forgejo", token=False, data=body, headers={"Content-Type": "application/json", "X-Forgejo-Signature": sig})
    check("webhook: valid signature accepted", st == 200 and str(w.get("result", "")).startswith("accepted"), (st, w))
    st, w = call("POST", "/api/webhooks/forgejo", token=False, data=body, headers={"Content-Type": "application/json", "X-Forgejo-Signature": "00" * 32})
    check("webhook: bad signature -> 401", st == 401, (st, w))
    body2 = json.dumps({"ref": "refs/heads/main", "after": commit1, "repository": {"full_name": full_name}}).encode()
    st, w = call("POST", "/api/webhooks/forgejo", token=False, data=body2, headers={"Content-Type": "application/json", "X-Gitea-Signature": hmac.new(secret, body2, hashlib.sha256).hexdigest()})
    check("webhook: a push of a commit this server pushed is ignored", st == 200 and str(w.get("result", "")).startswith("ignored"), (st, w))
    body3 = json.dumps({"ref": "refs/heads/main", "repository": {"full_name": "other/repo"}}).encode()
    st, w = call("POST", "/api/webhooks/forgejo", token=False, data=body3, headers={"Content-Type": "application/json", "X-Forgejo-Signature": hmac.new(secret, body3, hashlib.sha256).hexdigest()})
    check("webhook: other repository ignored", st == 200 and str(w.get("result", "")).startswith("ignored"), (st, w))
else:
    print("SKIP webhook (no --webhook-secret-file)")

# auth
st, _ = call("POST", "/api/recipes", {"cook": "x"}, token=False)
check("write without a login -> 401", st == 401)
st, _ = call("POST", "/api/recipes", {"cook": "x"}, token=False, headers={"Authorization": "Bearer not-a-login"})
check("write with a bearer token instead of a login -> 401", st == 401)

# delete through the API (needs the revision), then nothing of this run is left
st, a = delete_recipe(rid)
check("delete with the revision -> commit", st == 200 and a["changed"] and a["commit"], (st, a))
cleanup()
check("no e2e recipes left", not [x for x in call("GET", "/api/recipes?limit=500", token=False)[1]["recipes"] if x["slug"].startswith("e2e")])

print("\nFAILS:", fails if fails else "none")
sys.exit(1 if fails else 0)
