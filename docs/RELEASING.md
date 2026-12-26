# Releasing

How a version of Simmer is made and published. A person follows it step by step; the
publishing itself is done by a workflow (`.github/workflows/release.yml`), started by a tag.

Where things live: the project is **developed in a private repository**, and the public
repository on GitHub, <https://github.com/kopper42/simmer>, receives an export of it for each
release, without the development history and without the documents that belong to one
installation. GitHub takes issues, not pull requests; a fix offered in an issue is applied to
the development repository by hand ([CONTRIBUTING.md](../CONTRIBUTING.md#where-changes-go)).
Nothing is developed in the public repository directly.

## The version number

- It has **one home: `version` in `Cargo.toml`.** Everything else reads it from there:
  `simmer --version`, `GET /api/version` (and the page footer), the start-up log line, and
  the image label `org.opencontainers.image.version`. `Cargo.lock` repeats it and is updated
  by cargo.
- The **install instructions and the compose files name it too**: the image
  `ghcr.io/kopper42/simmer:X.Y.Z`, the files of the tag `vX.Y.Z`, and "release **X.Y.Z**" at the
  top of the guides, so that what a reader copies from a tag installs that tag.
  `scripts/release-version.sh --set X.Y.Z` writes the version into every one of these places
  and into `Cargo.toml` and `Cargo.lock`; `--check vX.Y.Z` fails when any of them disagrees with
  the tag. The release workflow runs the check.
- Next to it, every build carries its **commit** and build time: in `--version`
  (`simmer 1.2.3 (commit 0123456789ab, built 2027-01-31T18:45:02Z)`), in `/api/version`
  (`commit`, `commit_short`, `dirty`, `build_time`), and in the image labels
  `org.opencontainers.image.revision` and `.created`. `scripts/build-image.sh` passes them
  into the image build; the build stops if the version it was given is not the one in
  `Cargo.toml`.
- Numbers are `MAJOR.MINOR.PATCH` ([Semantic Versioning](https://semver.org)). While the
  major number is 0, a new MINOR may change behaviour or settings; a PATCH never does. From
  1.0.0 on: PATCH for fixes, MINOR for additions that need nothing from the operator, MAJOR
  for anything that needs an action or removes something. A release that changes the
  database always says so under "Upgrading".
- A **prerelease** has a suffix: `X.Y.Z-rc.N`. It is published under its exact tag only and
  is marked as a prerelease on GitHub.

## Image tags

| Tag | Example for 1.4.2 | Moves? | Set by | Use it when |
|---|---|---|---|---|
| `X.Y.Z` | `1.4.2` | never | `release.yml`, from the tag | you want to decide about every upgrade |
| `X.Y` | `1.4` | to each new patch of that minor line | `promote.yml`, by hand | you want fixes without changes |
| `latest` | `latest` | to the newest stable release | `promote.yml`, by hand | you want the newest version |

`scripts/release-tags.sh X.Y.Z <published versions...>` computes them, and its test
(`scripts/tests/release-tags.test.sh`) holds the rules: a prerelease gets its exact tag only;
the newest stable version gets all three; a patch for an older minor line (1.3.9 after 1.4.2)
moves `1.3` but not `latest`. There is no bare major tag (`1`): a minor release may bring a
database change, and a tag that crosses one silently would undo the point of pinning.

- The exact tag never changes. `release.yml` refuses a version whose exact tag exists already;
  a new base image or a newer `yt-dlp` is a new patch release.
- The image is published for amd64 only. The `Dockerfile` builds arm64 as well, but no arm64
  image is published until one has been built and tested on arm64.
- `scripts/build-image.sh` builds in Docker's image format, so Podman reads the health check
  from it; the compose examples carry the check themselves anyway.

## Between releases

- Changes are recorded under `## [Unreleased]` in `CHANGELOG.md` as they are merged, with
  an "Upgrading" line whenever an operator has to know or do something.
- A new database migration (a file in `migrations/` and in `migrations-sqlite/`) always gets
  an "Upgrading" line: it is what makes going back need the copy in `backups/` or a dump
  ([INSTALL.md](INSTALL.md#going-back-a-version)).
- Updating `yt-dlp` and `deno` in the image: the `Dockerfile` says how (version and checksum
  of each), for `deno` also `scripts/deno-notices.py` to remake `THIRD_PARTY_NOTICES-deno.txt`
  (its help gives the command), then `scripts/third-party-notices.py` to refresh
  `THIRD_PARTY_NOTICES.txt`, then
  `scripts/build-image.sh && scripts/image-test.sh`.

## Making a release

### 1. Prepare, in the development repository

1. **Pick the number** `X.Y.Z` by the rules above (or `X.Y.Z-rc.N` for a rehearsal).
2. **One commit on the main branch**, named `Release X.Y.Z`:
   - `scripts/release-version.sh --set X.Y.Z` (Cargo.toml, Cargo.lock, compose files, guides);
   - `CHANGELOG.md`: rename `## [Unreleased]` to `## [X.Y.Z] - YYYY-MM-DD`, make sure it has an
     "Upgrading" note if a database change, a renamed setting or a changed default is in it,
     and add a new empty `## [Unreleased]` above it. (A prerelease may use the entry of the
     version it leads to.)
3. **Check that commit**:
   - the test workflow is green on it (Rust on PostgreSQL and on SQLite, UI, scripts, image);
   - `scripts/ci/audit.sh deps` and `scripts/ci/audit.sh image IMAGE` (the image built from it) pass, or each finding
     is accepted with its reason ([CI.md](CI.md#vulnerability-checks));
   - `scripts/ci/pin-images.sh --outdated` passes: the pinned base and CI images are the ones
     their tags name today ([CI.md](CI.md#pinned-images)). If not, refresh them first;
   - the upgrade drill from the previous release passes on both databases:
     `scripts/compose-drill.py --scenario upgrade --backend sqlite|postgres
     --image <new image> --baseline-image <image of the previous release>`. It reads from the
     database whether the upgrade changed it, and says so: with a change, the older version
     must refuse the database and the copy from before the upgrade is put back; without one,
     the older version must start on the same data with nothing lost.

### 2. Export the public tree

From the release commit, in a directory that does not exist yet. Keep your own names (hosts,
user names, addresses) in a file of patterns outside the repository, one extended regular
expression per line:

```bash
PUBLISHABLE_DENY_FILE=/path/to/your-names.txt scripts/make-public-tree.sh --strict /tmp/simmer-X.Y.Z
```

It fails, and says where, when a file holds text of one particular site
(`scripts/check-publishable.sh`, with your patterns), when a link in a document points at
nothing, or when a document or script names a file that was left out
(`scripts/public-exclude.txt` lists those). Fix what it reports in the development
repository, commit, and export again into a new directory. Never edit the exported tree by
hand: every change goes through the development repository and a new export.

### 3. Commit it to the public checkout

The public checkout is a clone of the GitHub repository, kept apart from the development
repository. Its commits carry the public identity (a name and the GitHub no-reply address),
never the development repository's.

```bash
cd ~/simmer-public                                   # the public checkout, on main, clean
rsync -a --delete --exclude .git /tmp/simmer-X.Y.Z/ ./
git add -A && git commit -m "Simmer X.Y.Z"           # at once, before anything else touches the tree
git log -1 --format='%an <%ae>'                      # the public identity, nothing else
git show --stat HEAD | less                          # what changed since the last release
bash scripts/check-publishable.sh                    # reads the committed files only
```

For the very first release the checkout is made with `git init -b main` in the exported
directory instead, and the commit is the repository's first.

Then check exactly that commit in a disposable clone, so that nothing outside the commit
helps: `git clone ~/simmer-public /tmp/simmer-check && cd /tmp/simmer-check`, then
`bash scripts/test-scripts.sh` and `scripts/build-image.sh -t simmer:check && scripts/image-test.sh simmer:check`.

### 4. Push, tag, publish

Push the commit, wait for the test and image workflows to pass on GitHub, then tag it:

```bash
git push origin main
git tag -a vX.Y.Z -m "Simmer X.Y.Z" && git push origin vX.Y.Z
```

The tag starts `release.yml`, which **waits for a reviewer's approval** before its first step
(Actions, the waiting run, Review deployments; see below). Then it checks that every place
names `X.Y.Z`, refuses an exact image tag that exists (without a login: the package is public),
checks the Rust dependencies for known vulnerabilities, builds the image once and records its
image id, runs `scripts/image-test.sh`, the compose drills, the journey tests (packages from
`npm ci`) and the image scan on that very image, checking after each that the tag still names
that id. Only then does it log in to ghcr.io, push that id as `ghcr.io/kopper42/simmer:X.Y.Z`,
pull it back and compare image ids, and drafts the GitHub release with the compose files, the
image digest and `SHA256SUMS`. If it fails before the push, fix the cause in the development
repository and release the next patch (or the next `-rc.N`); a tag is never moved.

#### The release environment

The publishing job runs in a GitHub environment named `release`. It is set up once, on GitHub
(Settings, Environments, `release`):

- **Required reviewers:** the people who may let a release through. GitHub then holds the job
  until one of them approves it, so pushing a tag is not enough to publish an image.
- **Deployment branches and tags:** "Selected branches and tags", with the tag rule `v*`.

GitHub creates a missing environment by itself, with no rule at all. So the job's first step
reads the environment and fails when it has no required reviewers. To check that the gate
works, push a release-candidate tag and see that the run waits and names you as reviewer.

### 5. Check from outside, then publish and promote

1. From a machine that has never seen the project, logged in nowhere: follow the release's
   [INSTALL.md](INSTALL.md) quick start with the published image, and
   [AI_INSTALL.md](AI_INSTALL.md) with an assistant that has only the repository's address.
2. Publish the drafted release on GitHub (Releases, edit, Publish).
3. For a stable release: run `promote.yml` (Actions, promote, Run workflow, the version). It
   moves `X.Y` and `latest` as `scripts/release-tags.sh` says, to the same image; nothing is
   built.

## Answering a request for source code

`THIRD_PARTY_NOTICES.txt` makes a written offer: for three years after an image was last
distributed, anyone may ask for the source of its GPL- and LGPL-licensed Debian packages. To
answer one, take `/usr/share/doc/simmer/debian-packages.txt` from that image (`docker run --rm
--entrypoint cat ghcr.io/kopper42/simmer:<version> /usr/share/doc/simmer/debian-packages.txt`),
download each named source package at its exact version from <https://snapshot.debian.org/>
(for example `dget` on the `.dsc` file there), and share the files. So keep every published
image, or at least its `debian-packages.txt`, for those three years.

## What a release does not do

- It builds no tarball and no binary for download: the image and the compose files are the
  release. A build from source starts from the tag ([INSTALL.md](INSTALL.md#3-bare-metal-after-a-git-clone-linux)).
- Images are not signed, and no SBOM or provenance is attached. `THIRD_PARTY_NOTICES.txt`
  (also in the image, in `/usr/share/doc/simmer/`) lists what the image contains.
