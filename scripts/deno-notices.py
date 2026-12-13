#!/usr/bin/env python3
"""Write THIRD_PARTY_NOTICES-deno.txt: the notices of what the deno binary in the image contains.

Deno's release ships the binary without a list of the code compiled into it. This script makes
that list for the version the Dockerfile downloads (ARG DENO_VERSION), from two sources:

  - V8 and the native libraries built into it, from the rusty_v8 release that Deno's Cargo.lock
    names (the `v8` crate): their license files are fetched from the upstream repositories at
    the exact revisions rusty_v8 pins (its git submodules). Build and test tools are left out.
  - The Rust crates compiled into the deno binary for x86_64 and aarch64 Linux, from Deno's
    Cargo.lock, as scripts/third-party-notices.py does for Simmer.

Run it again whenever DENO_VERSION changes; scripts/third-party-notices.py --check refuses a
file made for another version. It needs the network, python3 and cargo, so it runs in the build
image with Deno's source next to it (the crates are downloaded into a cache volume):

  v=2.9.8; w=/some/empty/dir
  curl -fsSL https://codeload.github.com/denoland/deno/tar.gz/refs/tags/v$v | tar -xz -C "$w"
  docker run --rm -e RUSTUP_TOOLCHAIN=1.100.1 -e GH_TOKEN \\
    -v deno-notices-cargo:/usr/local/cargo/registry -v "$w/deno-$v":/deno -v "$PWD":/src -w /deno \\
    rust:1.100.1-trixie sh -ec '
      for t in x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu; do
        cargo metadata --format-version 1 --locked --filter-platform $t \\
          --manifest-path cli/Cargo.toml > /tmp/meta-$t.json
      done
      python3 /src/scripts/deno-notices.py /tmp/meta-*.json'

GH_TOKEN (optional) raises GitHub's limit on API requests.
"""
import base64
import hashlib
import importlib.util
import json
import os
import re
import sys
import time
import urllib.error
import urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "THIRD_PARTY_NOTICES-deno.txt")
sys.dont_write_bytecode = True  # importing the other script leaves no __pycache__ behind
spec = importlib.util.spec_from_file_location("tpn", os.path.join(ROOT, "scripts", "third-party-notices.py"))
tpn = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tpn)

# rusty_v8's submodules that hold code compiled into the v8 crate's static library. The others
# (build, buildtools, tools/clang, tools/win, third_party/jinja2, third_party/markupsafe,
# third_party/rust) are build tools; the crates in third_party/rust that deno links come from
# its Cargo.lock and are listed in part B.
LINKED_SUBMODULES = [
    "v8", "third_party/icu", "third_party/abseil-cpp", "third_party/fp16/src",
    "third_party/libc++/src", "third_party/libc++abi/src", "third_party/libunwind/src",
    "third_party/fast_float/src", "third_party/llvm-libc/src", "third_party/simdutf",
    "third_party/highway/src", "third_party/partition_alloc", "third_party/dragonbox/src",
]
# V8's own third_party folders that are tools or tests, not code in the library.
V8_THIRD_PARTY_SKIP = {"colorama", "googletest"}
# partition_alloc ships no license file of its own: its files say "governed by a BSD-style
# license that can be found in the LICENSE file" of Chromium.
CHROMIUM_LICENSE = ("chromium/src", "LICENSE")


def get(url, api=False):
    req = urllib.request.Request(url, headers={"User-Agent": "simmer-deno-notices"})
    if api and os.environ.get("GH_TOKEN"):
        req.add_header("Authorization", f"Bearer {os.environ['GH_TOKEN']}")
    for attempt in range(6):
        try:
            with urllib.request.urlopen(req, timeout=120) as r:
                return r.read()
        except urllib.error.HTTPError as e:
            # googlesource answers 429/503 to a quick series of requests
            if e.code not in (429, 500, 502, 503) or attempt == 5:
                sys.exit(f"deno-notices: {url}: {e}")
        except OSError as e:
            if attempt == 5:
                sys.exit(f"deno-notices: {url}: {e}")
        time.sleep(2 ** attempt)


def gh_api(path):
    return json.loads(get(f"https://api.github.com/{path}", api=True))


def gh_raw(repo, rev, path):
    return get(f"https://raw.githubusercontent.com/{repo}/{rev}/{path}").decode("utf-8", "replace")


def gs_list(repo, rev, path=""):
    body = get(f"https://chromium.googlesource.com/{repo}/+/{rev}/{path}?format=JSON").decode()
    return [e["name"] for e in json.loads(body.split("\n", 1)[1])["entries"]]


def gs_raw(repo, rev, path):
    return base64.b64decode(get(f"https://chromium.googlesource.com/{repo}/+/{rev}/{path}?format=TEXT")).decode("utf-8", "replace")


def text_of(t):
    return t.replace("\r\n", "\n").rstrip() + "\n"


class Source:
    """A repository at a revision, on GitHub or on chromium.googlesource.com."""

    def __init__(self, url, rev):
        self.url, self.rev = url.removesuffix(".git"), rev
        m = re.match(r"https://github\.com/(.+)$", self.url)
        self.gh = m.group(1) if m else None
        self.gs = self.url.removeprefix("https://chromium.googlesource.com/") if not self.gh else None

    def list(self, path=""):
        if self.gh:
            return [e["name"] for e in gh_api(f"repos/{self.gh}/contents/{path}?ref={self.rev}")]
        return gs_list(self.gs, self.rev, path)

    def read(self, path):
        return text_of(gh_raw(self.gh, self.rev, path) if self.gh else gs_raw(self.gs, self.rev, path))

    def license_files(self, path=""):
        names = [n for n in self.list(path) if tpn.LICENSE_FILE.match(n) and not n.endswith(".html")]
        return [(n, self.read(f"{path}/{n}" if path else n)) for n in sorted(names)]


def native_part(v8_version):
    tag = f"v{v8_version}"
    gitmodules = gh_raw("denoland/rusty_v8", tag, ".gitmodules")
    urls = dict(re.findall(r"path = (\S+)\s+url = (\S+)", gitmodules))
    components = []  # (name, where, [(file, text)])
    rusty = Source("https://github.com/denoland/rusty_v8", tag)
    components.append((f"rusty_v8 {v8_version} (the v8 crate)", f"{rusty.url} at {tag}", rusty.license_files()))
    for path in LINKED_SUBMODULES:
        rev = gh_api(f"repos/denoland/rusty_v8/contents/{path}?ref={tag}")["sha"]
        src = Source(urls[path], rev)
        files = src.license_files()
        if path == "third_party/partition_alloc" and not files:
            files = [(f"{CHROMIUM_LICENSE[0]}/{CHROMIUM_LICENSE[1]}", gs_raw(CHROMIUM_LICENSE[0], "main", CHROMIUM_LICENSE[1]))]
        components.append((path, f"{src.url} at {rev}", files))
        if path == "v8":
            for d in sorted(e for e in src.list("third_party")):
                if d in V8_THIRD_PARTY_SKIP:
                    continue
                files = src.license_files(f"third_party/{d}")
                if files:
                    components.append((f"v8/third_party/{d}", f"{src.url}/tree/{rev}/third_party/{d}", files))
    for name, _, files in components:
        if not files:
            sys.exit(f"deno-notices: no license file found for {name}")

    out = [tpn.rule(), f"PART A. V8 AND THE NATIVE LIBRARIES BUILT INTO IT (rusty_v8 {v8_version})\n", tpn.rule(), "\n",
           "The v8 crate links a static library built from V8 and the libraries below, at the\n",
           "revisions rusty_v8 pins. Each is listed with where its source is and the license files it\n",
           "ships; the texts follow, each once, with the components it belongs to.\n\n"]
    for name, where, files in components:
        out.append(f"  {name}\n      {where}\n      {', '.join(f for f, _ in files)}\n")
    out.append("\n")
    texts = {}
    for name, _, files in components:
        for f, text in files:
            h = hashlib.sha256(tpn.norm(text).encode()).hexdigest()
            texts.setdefault(h, (text, []))[1].append(f"{name} ({f})")
    for text, who in texts.values():
        out += [tpn.rule("-"), "Used by:\n"] + [f"  {w}\n" for w in who] + [tpn.rule("-"), text, "\n"]
    return "".join(out)


def main():
    files = sys.argv[1:]
    if not files:
        sys.exit(__doc__)
    with open(os.path.join(ROOT, "Dockerfile"), encoding="utf-8") as fh:
        deno_version = re.search(r"^ARG DENO_VERSION=(\S+)$", fh.read(), re.M).group(1)
    pkgs, linked, _ = tpn.collect(files)
    root = [p for p in pkgs.values() if p["name"] == "deno" and p["source"] is None]
    if not root or root[0]["version"] != deno_version:
        sys.exit(f"deno-notices: the metadata is for deno {root[0]['version'] if root else '?'}, "
                 f"the Dockerfile downloads {deno_version}")
    v8 = sorted({pkgs[i]["version"] for i in linked if pkgs[i]["name"] == "v8"})
    if len(v8) != 1:
        sys.exit(f"deno-notices: expected one v8 crate in deno, found {v8}")
    tpn.APACHE2 = tpn.load_apache2(pkgs, linked)
    head = (f"THIRD-PARTY NOTICES FOR DENO {deno_version} IN THE SIMMER CONTAINER IMAGE\n\n"
            f"The image holds Deno {deno_version} (/usr/local/bin/deno), downloaded unchanged from\n"
            "https://github.com/denoland/deno/releases; Deno itself is MIT-licensed (see\n"
            "THIRD_PARTY_NOTICES.txt). Deno's release ships no list of the code compiled into the\n"
            "binary, so this file gives it: part A from the rusty_v8 release Deno uses, part B from\n"
            f"Deno's Cargo.lock at tag v{deno_version}. Generated by scripts/deno-notices.py: do not edit\n"
            "by hand. In the image it is /usr/share/doc/simmer/THIRD_PARTY_NOTICES-deno.txt.\n\n")
    crates = tpn.crate_part(pkgs, linked, "PART B. RUST CRATES COMPILED INTO THE DENO BINARY",
                            f"From Deno's Cargo.lock at tag v{deno_version}.", "Deno")
    text = head + native_part(v8[0]) + "\n" + crates
    with open(OUT, "w", encoding="utf-8") as fh:
        fh.write(text.rstrip() + "\n")
    print(f"deno-notices: wrote {os.path.relpath(OUT, ROOT)} (rusty_v8 {v8[0]}, {len(linked)} crates)")


if __name__ == "__main__":
    main()
