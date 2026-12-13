"""End-to-end check of a RUNNING simmer's MCP endpoint (streamable HTTP, bearer token).

Usage:
  TOKEN=<bearer token> python3 scripts/mcp_live.py --target URL/mcp --read-only
  TOKEN=<bearer token> python3 scripts/mcp_live.py --target URL/mcp --disposable-target HOST:PORT

There is no default target. --read-only calls only tools that read (version, search, get,
preview of unsaved text, exports, lists, sync status) and is safe against any server,
production included; MCP needs the bearer token for reads too. A write run creates, edits,
tags, imports and deletes test recipes (slugs and labels starting with "mcp"), which become
commits in the target's recipes repository: it needs --disposable-target naming the same
host:port as --target, and production hosts are refused (scripts/live_target.py).

Writes follow the current contract (docs/MCP.md): recipes_update / recipes_delete and the
single-recipe label tools carry `expected_revision`, writes carry an `idempotency_key`, and the
multi-file tools (recipes_import, labels_create/rename/merge/delete for tags and categories,
ingredients_rename/merge) are called with preview=true first and then with the
returned preview_token.
"""
import json
import os
import sys
import urllib.error
import urllib.request
import uuid

sys.dont_write_bytecode = True  # no __pycache__ next to the scripts
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from live_target import guard, parse_args  # noqa: E402


ARGS = parse_args(__doc__.split("\n\n")[0], "the MCP endpoint, e.g. http://127.0.0.1:8080/mcp")
URL = ARGS.target
RO = ARGS.read_only
TOKEN = os.environ.get("TOKEN") or sys.exit("TOKEN=<bearer token> is required (MCP needs it for every call)")
READ_TOOLS = {"server_version", "recipes_search", "recipes_get", "recipes_preview", "recipes_export", "operations_get",
              "labels_list", "ingredients_list", "repo_sync_status"}
_id = 0
sid = None
fails = []


def rpc(method, params=None, notify=False, token=True):
    global _id, sid
    msg = {"jsonrpc": "2.0", "method": method}
    if params is not None:
        msg["params"] = params
    if not notify:
        _id += 1
        msg["id"] = _id
    h = {"Content-Type": "application/json", "Accept": "application/json, text/event-stream"}
    if token:
        h["Authorization"] = "Bearer " + TOKEN
    if sid:
        h["Mcp-Session-Id"] = sid
    req = urllib.request.Request(URL, data=json.dumps(msg).encode(), headers=h, method="POST")
    try:
        with urllib.request.urlopen(req, timeout=120) as r:
            sid = r.headers.get("Mcp-Session-Id", sid)
            b = r.read().decode()
            if notify or not b.strip():
                return r.status, None
            if r.headers.get("Content-Type", "").startswith("text/event-stream"):
                for line in b.splitlines():
                    if line.startswith("data:") and line[5:].strip():
                        return r.status, json.loads(line[5:])
            return r.status, json.loads(b)
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode()[:200]


def check(name, cond, extra=""):
    print(("PASS " if cond else "FAIL ") + name + ((" -- " + str(extra)[:400]) if not cond else ""))
    if not cond:
        fails.append(name)
    return cond


def tool(name, args=None):
    a = args or {}
    if name not in READ_TOOLS:
        guard(RO, f"tool {name}")
    st, r = rpc("tools/call", {"name": name, "arguments": a})
    if st != 200 or not isinstance(r, dict) or "result" not in r:
        return None, (st, r)
    res = r["result"]
    return res, res.get("structuredContent")


def ok(name, args=None, cond=lambda d: True, label=None):
    res, d = tool(name, args)
    good = res is not None and not res.get("isError") and bool(cond(d))
    check(label or name, good, (res, d) if res is None else (res.get("isError"), json.dumps(d)[:300]))
    return d or {}


def key():
    return "mcp-" + str(uuid.uuid4())


def bulk(name, args, cond=lambda d: True, label=None):
    """Preview, then execute with the token (and an idempotency key)."""
    label = label or name
    pv = ok(name, dict(args, preview=True), lambda d: d.get("preview") is True and d.get("preview_token"), f"{label}: preview")
    if not pv.get("preview_token"):
        return pv, {}
    return pv, ok(name, dict(args, preview_token=pv["preview_token"], idempotency_key=key()), cond, label)


def rev(ref):
    _, d = tool("recipes_get", {"id": ref})
    return (d or {}).get("blob_sha")


# ------------------------------------------------------------------------------------------
# session and reads (also the whole --read-only run)
# ------------------------------------------------------------------------------------------
st, r = rpc("tools/list", {}, token=False)
check("no token -> 401", st == 401, (st, r))
st, r = rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "mcp_live", "version": "2"}})
if not check("initialize", st == 200 and isinstance(r, dict) and "result" in r, (st, r)):
    sys.exit(1)
print("   server:", r["result"].get("serverInfo"), "proto", r["result"].get("protocolVersion"))
rpc("notifications/initialized", {}, notify=True)
st, r = rpc("tools/list", {})
tools = r["result"]["tools"]
names = {t["name"] for t in tools}
check("tools/list", len(names) >= 35, len(names))
check("write-contract tools present", {"operations_get", "recipes_preview", "recipes_scale", "labels_list"} <= names, sorted(names))
check("every tool has a description and a JSON schema", all(t.get("description") and t.get("inputSchema", {}).get("type") == "object" for t in tools))
ok("server_version", cond=lambda d: d["name"] == "simmer" and len(d.get("commit") or "") == 40)
st0 = ok("repo_sync_status", cond=lambda d: isinstance(d.get("recipes"), int), label="repo_sync_status (recipe count)")
N = st0.get("recipes", 0)
print("   recipes in the index:", N)
lst = ok("recipes_search", {"limit": 3}, lambda d: isinstance(d.get("total"), int), "recipes_search")
first = (lst.get("recipes") or [None])[0]
if first:
    ok("recipes_get", {"id": first["id"]}, lambda d: d["id"] == first["id"] and d.get("blob_sha"), "recipes_get by id")
    ok("recipes_get", {"id": first["slug"]}, lambda d: d["id"] == first["id"], "recipes_get by slug")
    ok("recipes_export", {"recipes": [first["id"]]}, lambda d: d["count"] == 1 and isinstance(d["files"][0].get("content"), str), "recipes_export of one recipe")
ok("recipes_preview", {"cook": ">> title: Preview only\n\nMix @flour{100%g}.\n"}, label="recipes_preview (writes nothing)")
ok("recipes_export", {}, lambda d: d["count"] == N, "recipes_export")
ok("labels_list", {"kind": "tag"}, lambda d: "items" in d, "labels_list (tags)")
ok("labels_list", {"kind": "category"}, lambda d: "items" in d, "labels_list (categories)")
ok("ingredients_list", {"limit": 5}, lambda d: "items" in d)
res, d = tool("recipes_get", {"id": "no-such-recipe-" + uuid.uuid4().hex[:8]})
check("recipes_get unknown -> structured not_found", res and res.get("isError") and d["error"]["code"] == "not_found", (res, d))
if RO:
    print("\nread-only run; FAILS:", fails if fails else "none")
    sys.exit(1 if fails else 0)

# ------------------------------------------------------------------------------------------
# writes (disposable target only)
# ------------------------------------------------------------------------------------------
def cleanup():
    _, d = tool("recipes_search", {"q": "mcp", "limit": 500})
    for x in (d or {}).get("recipes", []):
        if x["slug"].startswith("mcp-"):
            tool("recipes_delete", {"id": x["id"], "expected_revision": x["blob_sha"], "idempotency_key": key()})
    for kind in ("tag", "category"):
        _, d = tool("labels_list", {"kind": kind})
        for it in (d or {}).get("items", []):
            if it["name"].lower().startswith("mcp"):
                _, pv = tool("labels_delete", {"kind": kind, "name": it["name"], "preview": True})
                if (pv or {}).get("preview_token"):
                    tool("labels_delete", {"kind": kind, "name": it["name"], "preview_token": pv["preview_token"], "idempotency_key": key()})


cleanup()
ok("repo_sync", {}, lambda d: d["new_head"] and not d["errors"])
before = ok("repo_sync_status").get("local_head")
k = key()
create = {"title": "MCP Test Soup", "slug": "mcp-test-soup", "description": "A test soup.", "servings": 2, "tags": ["mcp-test"], "categories": ["MCP Soup"],
          "steps": ["Simmer @mcp carrot{3} and @mcp stock{500%ml} in a #pot for ~{20%minutes}.", "Season with @mcp salt."], "idempotency_key": k}
d = ok("recipes_create", create,
       lambda d: d["changed"] and d["commit"] and d["outcome"] == "saved_indexed" and d["operation_id"] == k and d["revision"], "recipes_create (commit)")
commit, revision = d.get("commit"), d.get("revision")
after = ok("repo_sync_status").get("local_head")
check("the commit is the new HEAD of the server clone", after == commit and commit != before, (before, after, commit))
ok("recipes_create", create, lambda d: d["replayed"] is True and d["commit"] == commit, "recipes_create replay (same idempotency_key, no second recipe)")
ok("operations_get", {"id": k}, lambda d: d["status"] == "saved" and d["commit"] == commit, "operations_get after create")
upd = {"id": "mcp-test-soup", "title": "MCP Test Soup", "servings": 3, "tags": ["mcp-test"], "steps": ["Simmer @mcp carrot{3} and @mcp stock{500%ml} in a #pot for ~{25%minutes}."]}
res, e = tool("recipes_update", dict(upd, idempotency_key=key()))
check("recipes_update without expected_revision -> revision_required", res and res.get("isError") and e["error"]["code"] == "revision_required", (res, e))
res, e = tool("recipes_update", dict(upd, expected_revision="0" * 40, idempotency_key=key()))
check("recipes_update with a stale revision -> revision_mismatch", res and res.get("isError") and e["error"]["reason"] == "revision_mismatch" and e["error"]["current_revision"] == revision, (res, e))
ok("recipes_update", dict(upd, expected_revision=revision, idempotency_key=key()),
   lambda d: d["changed"] and d["recipe"]["servings"] == 3 and d["recipe"]["timers"][0]["seconds"] == 1500 and d["recipe"]["description"] == "A test soup.",
   "recipes_update (description it did not send is kept)")
ok("labels_assign", {"kind": "tag", "id": "mcp-test-soup", "name": "mcp-assigned", "expected_revision": rev("mcp-test-soup"), "idempotency_key": key()},
   lambda d: "mcp-assigned" in d["recipe"]["tags"], "labels_assign (tag)")
bulk("labels_create", {"kind": "tag", "name": "mcp-extra", "recipes": ["mcp-test-soup"]}, lambda d: d["edit"]["commit"], "labels_create (tag) with a recipe")
bulk("labels_rename", {"kind": "tag", "name": "mcp-assigned", "new_name": "mcp-assigned2"}, lambda d: d["changed_recipes"] == 1, "labels_rename (tag)")
bulk("labels_merge", {"kind": "tag", "sources": ["mcp-assigned2", "mcp-extra"], "target": "mcp-test"}, lambda d: d["changed_recipes"] == 1, "labels_merge (tag)")
ok("labels_unassign", {"kind": "tag", "id": "mcp-test-soup", "name": "mcp-test", "expected_revision": rev("mcp-test-soup"), "idempotency_key": key()},
   lambda d: "mcp-test" not in d["recipe"]["tags"], "labels_unassign (tag)")
# the old parameter name `recipe` is still accepted
ok("labels_assign", {"kind": "tag", "recipe": "mcp-test-soup", "name": "mcp-del", "expected_revision": rev("mcp-test-soup"), "idempotency_key": key()}, label="labels_assign (tag, for delete; old name `recipe`)")
bulk("labels_delete", {"kind": "tag", "name": "mcp-del"}, lambda d: d["changed_recipes"] == 1, "labels_delete (tag)")
bulk("labels_create", {"kind": "category", "name": "MCP Dinner"}, lambda d: True, "labels_create (category, definition only)")
ok("labels_assign", {"kind": "category", "id": "mcp-test-soup", "name": "MCP Dinner", "expected_revision": rev("mcp-test-soup"), "idempotency_key": key()},
   lambda d: "MCP Dinner" in d["recipe"]["categories"], "labels_assign (category)")
bulk("labels_rename", {"kind": "category", "name": "MCP Dinner", "new_name": "MCP Supper"}, lambda d: d["changed_recipes"] == 1, "labels_rename (category)")
bulk("labels_merge", {"kind": "category", "sources": ["MCP Supper"], "target": "MCP Soup"}, lambda d: d["changed_recipes"] == 1, "labels_merge (category)")
ok("labels_unassign", {"kind": "category", "id": "mcp-test-soup", "name": "MCP Soup", "expected_revision": rev("mcp-test-soup"), "idempotency_key": key()},
   lambda d: "MCP Soup" not in d["recipe"]["categories"], "labels_unassign (category)")
bulk("ingredients_rename", {"from": "mcp carrot", "to": "mcp carrots"}, lambda d: d["changed_recipes"] == 1, "ingredients_rename")
bulk("ingredients_merge", {"sources": ["mcp carrots", "mcp stock"], "target": "mcp veg"}, lambda d: d["changed_recipes"] == 1, "ingredients_merge")
ok("recipes_search", {"ingredient": "mcp veg"}, lambda d: d["total"] == 1 and d["recipes"][0]["slug"] == "mcp-test-soup", "recipes_search by ingredient after merge")
ok("recipes_get", {"id": "mcp-test-soup"}, lambda d: "@mcp veg{3}" in d["cook_source"] and "@mcp veg{500%ml}" in d["cook_source"], "recipes_get shows the rewritten .cook")
res, e = tool("ingredients_rename", {"from": "mcp veg", "to": "x", "idempotency_key": key()})
check("multi-file tool without preview_token -> revision_required", res and res.get("isError") and e["error"]["code"] == "revision_required", (res, e))
files = [{"name": "mcp-import-a.cook", "content": "Roast @mcp potato{4} for ~{40%minutes}.\n"}, {"name": "mcp-import-b.cook", "content": "Whisk @mcp cream{1%cup}.\n"}]
pv, done = bulk("recipes_import", {"files": files}, lambda d: d["created"] == 2 and d["commit"], "recipes_import (2 files, 1 commit)")
check("recipes_import: preview statuses equal the executed ones", [f["status"] for f in pv.get("files") or []] == [f["status"] for f in done.get("files") or []], (pv, done))
bulk("recipes_import", {"files": files[:1]}, lambda d: d["commit"] is None and d["created"] == 0, "recipes_import of a file already there (no commit)")

# delete through the same path (with the revision), then nothing of this run is left
ok("recipes_delete", {"id": "mcp-test-soup", "expected_revision": rev("mcp-test-soup"), "idempotency_key": key()},
   lambda d: d["changed"] and d["commit"] and d["revision"] is None, "recipes_delete mcp-test-soup")
bulk("recipes_delete_many", {"recipes": ["mcp-import-a", "mcp-import-b"]}, lambda d: d["removed"] == 2 and d["commit"], "recipes_delete_many (2 recipes, 1 commit)")
cleanup()
ok("recipes_search", {"q": "mcp"}, lambda d: not [x for x in d["recipes"] if x["slug"].startswith("mcp-")], "no test recipes left")
print("\nFAILS:", fails if fails else "none")
sys.exit(1 if fails else 0)
