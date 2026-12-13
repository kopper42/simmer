"""Target selection and safety checks shared by scripts/e2e_live.py and scripts/mcp_live.py.

Both scripts talk to a RUNNING simmer. Writes land in that server's Git repository, so
a write run needs two explicit, matching statements from the operator:

  --target URL                 the server (never defaulted)
  --disposable-target HOST:PORT  the same host:port again, saying "this one is disposable"

Production hosts (PRODUCTION_HOSTS, extended with SIMMER_PRODUCTION_HOSTS) are refused for
writes even then. --read-only needs only --target: it sends no request that can change
anything, and the scripts refuse to send one in that mode.
"""
import argparse
import os
import sys
import urllib.parse

# Short names a live service is commonly reached by. Name your own production hosts and
# addresses in SIMMER_PRODUCTION_HOSTS (comma or space separated).
PRODUCTION_HOSTS = {"simmer", "recipes"}


def production_hosts():
    # RECIPE_PRODUCTION_HOSTS is the older name of the same variable; both are read.
    extra = os.environ.get("SIMMER_PRODUCTION_HOSTS", "") + " " + os.environ.get("RECIPE_PRODUCTION_HOSTS", "")
    return PRODUCTION_HOSTS | {h.strip().lower() for h in extra.replace(",", " ").split() if h.strip()}


def netloc_of(url):
    u = urllib.parse.urlsplit(url)
    if u.scheme not in ("http", "https") or not u.hostname:
        raise ValueError(f"not an http(s) URL: {url!r}")
    port = u.port or (443 if u.scheme == "https" else 80)
    return u.hostname.lower(), port


def parse_args(description, target_help, extra=None):
    p = argparse.ArgumentParser(description=description, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--target", required=True, help=target_help)
    p.add_argument("--disposable-target", metavar="HOST:PORT",
                   help="required for a write run: the target's host:port again, confirming that the server and its "
                        "recipes repository are disposable (a test instance, never production)")
    p.add_argument("--read-only", action="store_true",
                   help="only read: no request that could change the server or its repository is sent")
    if extra:
        extra(p)
    a = p.parse_args()
    try:
        host, port = netloc_of(a.target)
    except ValueError as e:
        p.error(str(e))
    if a.read_only:
        return a
    if not a.disposable_target:
        p.error("a write run needs --disposable-target HOST:PORT naming the target (or use --read-only)")
    want = f"{host}:{port}"
    given = a.disposable_target.strip().lower()
    if given != want:
        p.error(f"--disposable-target {given!r} does not name the target {want!r}")
    if host in production_hosts():
        p.error(f"{host} is a production host; write runs are refused there (use --read-only)")
    return a


class ReadOnlyViolation(Exception):
    pass


def guard(read_only, what):
    """Raise before a request that could change something is sent in read-only mode."""
    if read_only:
        raise ReadOnlyViolation(f"read-only run: refusing to send {what}")


def die(msg):
    print(msg, file=sys.stderr)
    sys.exit(2)
