#!/usr/bin/env python3
"""Write THIRD_PARTY_NOTICES.txt, and check the licenses of the Rust crates.

Usage:
  scripts/third-party-notices.py            write THIRD_PARTY_NOTICES.txt at the repository root
  scripts/third-party-notices.py --check    write nothing; exit 1 when a crate has a license
                                            outside scripts/notices/allowed-licenses.txt, or when
                                            THIRD_PARTY_NOTICES.txt is not what this script writes
  scripts/third-party-notices.py --summary  print the crates and their licenses, counted by license

Options:
  --metadata FILE   read `cargo metadata --format-version 1` output from FILE (made with the same
                    CARGO_HOME as this run: the license files are read from the crate sources)
                    instead of running cargo. Give it once per target platform.

Needs python3 and cargo (it runs `cargo metadata --locked`, which downloads the crate sources
it has not seen yet). Where cargo is not installed, run it in the build image:

  docker run --rm -v "$PWD":/src -w /src rust:1.100.1-trixie \
    python3 scripts/third-party-notices.py --check

What goes into the file:
  - scripts/notices/components.txt, written by hand: Simmer itself, the sample recipes, the
    vendored JavaScript, and the programs the container image adds (yt-dlp, deno, the Debian
    packages). Lines of the form `@include <path>` are replaced by that file of the repository.
  - generated from Cargo.lock: every crate compiled into the `simmer` binary for
    x86_64-unknown-linux-gnu or aarch64-unknown-linux-gnu (normal dependencies of the library
    and the binary; not dev-dependencies, not build scripts, not proc-macros, which run only
    at build time), with its declared license and the license and notice files it ships.

The license check covers more than the notice: every crate needed to build the binary for those
targets, build-time crates included (a proc-macro's license matters to anyone who builds from
source). A declared license is an SPDX expression; it passes when one of its OR alternatives is
made only of licenses on the allow-list. "A/B", the old Cargo spelling, is read as "A OR B".
"""
import argparse
import hashlib
import json
import os
import re
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "THIRD_PARTY_NOTICES.txt")
COMPONENTS = os.path.join(ROOT, "scripts", "notices", "components.txt")
ALLOWED = os.path.join(ROOT, "scripts", "notices", "allowed-licenses.txt")
TARGETS = ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"]
BIN = "simmer"
LICENSE_FILE = re.compile(r"^(LICEN[CS]E|COPYING|COPYRIGHT|NOTICE|UNLICENSE|AUTHORS)([-_.].*)?$", re.I)
WIDTH = 100


# ----- SPDX expressions (the subset Cargo.toml files use) ---------------------------------------

def tokenize(expr):
    expr = expr.replace("/", " OR ")
    return re.findall(r"\(|\)|[A-Za-z0-9.+-]+", expr)


def parse(tokens):
    """expr := and ('OR' and)* ; and := atom ('AND' atom)* ; atom := id ['WITH' id] | '(' expr ')'.
    Returns a list of alternatives, each a set of license ids (with any exception attached)."""
    pos = 0

    def expr():
        nonlocal pos
        alts = conj()
        while pos < len(tokens) and tokens[pos].upper() == "OR":
            pos += 1
            alts = alts + conj()
        return alts

    def conj():
        nonlocal pos
        alts = atom()
        while pos < len(tokens) and tokens[pos].upper() == "AND":
            pos += 1
            right = atom()
            alts = [a | b for a in alts for b in right]
        return alts

    def atom():
        nonlocal pos
        if pos >= len(tokens):
            raise ValueError("expression ends early")
        t = tokens[pos]
        pos += 1
        if t == "(":
            alts = expr()
            if pos >= len(tokens) or tokens[pos] != ")":
                raise ValueError("missing )")
            pos += 1
            return alts
        if pos < len(tokens) and tokens[pos].upper() == "WITH":
            t = f"{t} WITH {tokens[pos + 1]}"
            pos += 2
        return [frozenset([t])]

    alts = expr()
    if pos != len(tokens):
        raise ValueError(f"unexpected {tokens[pos]!r}")
    return alts


def acceptable(license_expr, allowed):
    try:
        alts = parse(tokenize(license_expr))
    except (ValueError, IndexError) as e:
        return False, f"cannot read the license expression ({e})"
    for ids in alts:
        if all(i in allowed for i in ids):
            return True, " AND ".join(sorted(ids))
    return False, "no alternative made only of allowed licenses"


# ----- cargo metadata ------------------------------------------------------------------------

def metadata_runs(files):
    if files:
        for f in files:
            with open(f, encoding="utf-8") as fh:
                yield json.load(fh)
        return
    for target in TARGETS:
        out = subprocess.run(
            ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target],
            cwd=ROOT, check=True, stdout=subprocess.PIPE).stdout
        yield json.loads(out)


def walk(meta):
    """(crates in the binary, crates needed to build it), as package ids."""
    pkgs = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    root = meta["resolve"]["root"]

    def is_proc_macro(pid):
        return any("proc-macro" in t["kind"] for t in pkgs[pid]["targets"])

    linked, build = set(), set()
    # Linked: normal dependencies from the root, not through a proc-macro or a build script.
    stack = [root]
    while stack:
        pid = stack.pop()
        for d in nodes[pid]["deps"]:
            if not any(k["kind"] is None for k in d["dep_kinds"]):
                continue
            if d["pkg"] in linked or is_proc_macro(d["pkg"]):
                continue
            linked.add(d["pkg"])
            stack.append(d["pkg"])
    # Needed to build: normal and build dependencies, through anything.
    stack = [root]
    while stack:
        pid = stack.pop()
        for d in nodes[pid]["deps"]:
            if not any(k["kind"] in (None, "build") for k in d["dep_kinds"]):
                continue
            if d["pkg"] not in build:
                build.add(d["pkg"])
                stack.append(d["pkg"])
    return pkgs, linked, build


def collect(metadata_files):
    pkgs, linked, build = {}, set(), set()
    for meta in metadata_runs(metadata_files):
        p, l, b = walk(meta)
        pkgs.update(p)
        linked |= l
        build |= b
    return pkgs, linked, build


# ----- the notice --------------------------------------------------------------------------

def norm(text):
    return re.sub(r"\s+", " ", text).strip()


def is_apache2(text):
    t = norm(text)
    return ("Apache License" in t and "Version 2.0, January 2004" in t
            and "TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION" in t and len(t) > 8000)


def license_files(pkg):
    d = os.path.dirname(pkg["manifest_path"])
    names = set()
    if pkg.get("license_file"):
        names.add(os.path.normpath(pkg["license_file"]))
    for n in os.listdir(d):
        if LICENSE_FILE.match(n) and os.path.isfile(os.path.join(d, n)):
            names.add(n)
    files = []
    for n in sorted(names):
        with open(os.path.join(d, n), encoding="utf-8", errors="replace") as fh:
            files.append((n, fh.read().replace("\r\n", "\n").rstrip() + "\n"))
    return files


def components():
    out = []
    with open(COMPONENTS, encoding="utf-8") as fh:
        for line in fh:
            m = re.match(r"^@include (\S+)\s*$", line)
            if m:
                with open(os.path.join(ROOT, m.group(1)), encoding="utf-8") as inc:
                    out.append(inc.read().rstrip() + "\n")
            else:
                out.append(line)
    return "".join(out).rstrip() + "\n"


def rule(char="="):
    return char * WIDTH + "\n"


def render(pkgs, linked):
    return components() + "\n" + crate_part(
        pkgs, linked, "PART 4. RUST CRATES COMPILED INTO THE SIMMER BINARY",
        "Generated by scripts/third-party-notices.py from Cargo.lock: do not edit by hand.", "Simmer")


def crate_part(pkgs, linked, heading, generated_by, user):
    """The list of the crates in `linked` and the license texts they ship (`user` is the program
    they are compiled into). Also used by scripts/deno-notices.py."""
    crates = sorted((pkgs[i] for i in linked), key=lambda p: (p["name"], p["version"]))
    out = [rule(),
           f"{heading}\n", rule(), "\n",
           f"{generated_by}\n",
           f"{len(crates)} crates, for {' and '.join(TARGETS)}. Each crate is listed with the\n",
           f"license its Cargo.toml declares; where it offers a choice (OR), {user} uses it under\n",
           "any one of them. The license and notice files each crate ships follow the list, each\n",
           "text once, with the crates it belongs to.\n\n"]
    for p in crates:
        declared = p.get("license") or ("see its license file" if p.get("license_file") else "NO LICENSE DECLARED")
        out.append(f"  {p['name']} {p['version']}  ({declared})\n")
        if p.get("repository"):
            out.append(f"      {p['repository']}\n")
    texts = {}       # hash -> (text, [(crate, file)])
    apache_users = []
    no_files = []
    for p in crates:
        files = license_files(p)
        if not files:
            no_files.append(p)
        for name, text in files:
            who = f"{p['name']} {p['version']} ({name})"
            if is_apache2(text):
                apache_users.append(who)
                continue
            h = hashlib.sha256(norm(text).encode()).hexdigest()
            texts.setdefault(h, (text, []))[1].append(who)
    if no_files:
        out += ["\n", rule("-"), "Crates that ship no license file\n", rule("-"),
                "These declare their license in Cargo.toml only; the standard text of that license\n",
                "applies (for Apache-2.0 it is reproduced below).\n\n"]
        for p in no_files:
            out.append(f"  {p['name']} {p['version']}  ({p.get('license')})\n")
    out += ["\n", rule("-"), "Apache License 2.0\n", rule("-"),
            "The crates below ship the Apache License, Version 2.0. Their copies differ only in\n",
            "layout, so the text is given once, after the list.\n\n"]
    out += [f"  {w}\n" for w in apache_users]
    out += ["\n", APACHE2, "\n"]
    for text, who in sorted(texts.values(), key=lambda tw: tw[1][0]):
        out += [rule("-"), "Used by:\n"] + [f"  {w}\n" for w in who] + [rule("-"), text, "\n"]
    return "".join(out).rstrip() + "\n"


def load_apache2(pkgs, linked):
    """The Apache 2.0 text, from the first crate (by name) that ships it in full."""
    for p in sorted((pkgs[i] for i in linked), key=lambda p: (p["name"], p["version"])):
        for _, text in license_files(p):
            if is_apache2(text):
                return text
    return "(no crate ships the Apache License 2.0 text)\n"


def read_allowed():
    with open(ALLOWED, encoding="utf-8") as fh:
        return {l.split("#", 1)[0].strip() for l in fh} - {""}


def main():
    global APACHE2
    ap = argparse.ArgumentParser(description=__doc__.split("\n", 1)[0])
    ap.add_argument("--check", action="store_true")
    ap.add_argument("--summary", action="store_true")
    ap.add_argument("--metadata", action="append")
    args = ap.parse_args()

    pkgs, linked, build = collect(args.metadata)
    allowed = read_allowed()
    bad = []
    for pid in sorted(build | linked, key=lambda i: (pkgs[i]["name"], pkgs[i]["version"])):
        p = pkgs[pid]
        ok, why = acceptable(p.get("license") or "", allowed)
        if not ok:
            bad.append(f"  {p['name']} {p['version']}: {p.get('license') or 'no license declared'}: {why}")

    if args.summary:
        from collections import Counter
        c = Counter(pkgs[i].get("license") or "NONE" for i in linked)
        print(f"{len(linked)} crates in the binary, {len(build | linked)} needed to build it")
        for lic, n in sorted(c.items(), key=lambda x: (-x[1], x[0])):
            print(f"{n:4} {lic}")

    APACHE2 = load_apache2(pkgs, linked)
    text = render(pkgs, linked)
    rc = 0
    # The downloaded programs are named with their versions in components.txt: keep them in
    # step with the Dockerfile, which is where they are changed.
    with open(os.path.join(ROOT, "Dockerfile"), encoding="utf-8") as fh:
        dockerfile = fh.read()
    for arg, name in (("YTDLP_VERSION", "yt-dlp"), ("DENO_VERSION", "Deno")):
        m = re.search(rf"^ARG {arg}=(\S+)$", dockerfile, re.M)
        if m and f"{name} {m.group(1)} " not in text:
            bad.append(f"  scripts/notices/components.txt does not name {name} {m.group(1)}, "
                       f"the version the Dockerfile downloads ({arg})")
    m = re.search(r"^ARG DENO_VERSION=(\S+)$", dockerfile, re.M)
    deno_notices = os.path.join(ROOT, "THIRD_PARTY_NOTICES-deno.txt")
    try:
        with open(deno_notices, encoding="utf-8") as fh:
            first = fh.readline()
    except FileNotFoundError:
        first = ""
    if m and f"FOR DENO {m.group(1)} " not in first:
        bad.append(f"  THIRD_PARTY_NOTICES-deno.txt is not made for Deno {m.group(1)}, the version the "
                   "Dockerfile downloads: run scripts/deno-notices.py (see its help)")
    if bad:
        print("third-party-notices: crates with a license outside scripts/notices/allowed-licenses.txt,"
              " or notices out of step with the Dockerfile:", file=sys.stderr)
        print("\n".join(bad), file=sys.stderr)
        rc = 1
    if args.check:
        try:
            with open(OUT, encoding="utf-8") as fh:
                current = fh.read()
        except FileNotFoundError:
            current = ""
        if current != text:
            print("third-party-notices: THIRD_PARTY_NOTICES.txt is out of date; "
                  "run scripts/third-party-notices.py and commit the result", file=sys.stderr)
            rc = 1
        if rc == 0:
            print(f"third-party-notices: {len(linked)} crates in the binary, "
                  f"{len(build | linked)} to build it: licenses allowed, notice up to date")
    elif not args.summary:
        with open(OUT, "w", encoding="utf-8") as fh:
            fh.write(text)
        print(f"third-party-notices: wrote {os.path.relpath(OUT, ROOT)} ({len(linked)} crates)")
    return rc


APACHE2 = ""

if __name__ == "__main__":
    sys.exit(main())
