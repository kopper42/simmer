# Simmer: the production image. One image for amd64 and arm64.
#
#   scripts/build-image.sh                 build for this machine, tagged simmer:dev
#   scripts/build-image.sh --platform linux/arm64 -t simmer:arm64
#   docker build -t simmer .               also works; the labels then say "unknown"
#
# scripts/build-image.sh passes the version (from Cargo.toml), the commit and the build time,
# which end up in `simmer --version`, GET /api/version and the image labels. docs/INSTALL.md
# says how to run the image, docs/RELEASING.md how released images are tagged.
#
# The same file builds with podman (`DOCKER=podman scripts/build-image.sh`). Podman needs
# `--format docker` to keep the HEALTHCHECK; the script adds it.
#
# How a build for the other processor type works: the two build stages run on the build
# machine's own processor (--platform=$BUILDPLATFORM) and cross-compile, so the slow part is
# never emulated. Only the last stage runs programs of the target (apt-get), which needs
# emulation (qemu-user with binfmt_misc) on the build machine, for about a minute.

# The Rust and Debian releases are those of the systemd release build
# (scripts/build-release.sh, BUILD_IMAGE): change them together.
ARG RUST_IMAGE=rust:1.100.1-trixie@sha256:d8efef4176c256ac3b3a94cb964ce570e37906df5a818b4e8a0993a886b5932f
ARG DEBIAN_IMAGE=debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979

# ----- stage 1: programs that are downloaded, checked against a pinned checksum -----------
FROM --platform=$BUILDPLATFORM ${DEBIAN_IMAGE} AS downloads
ARG TARGETARCH
# yt-dlp reads video links (docs/DRAFTS.md). It is the Python program from the project's
# release page, not Debian's package, because YouTube changes often and Debian's copy ages.
# Deno is the JavaScript runtime yt-dlp needs for YouTube; it is most of what yt-dlp costs
# in image size.
#
# TO UPDATE: set the version, and the checksum from the release's own list:
#   yt-dlp: https://github.com/yt-dlp/yt-dlp/releases  -> SHA2-256SUMS, the line for "yt-dlp"
#   deno:   https://github.com/denoland/deno/releases  -> deno-<arch>-unknown-linux-gnu.zip.sha256sum
# then update the version in scripts/notices/components.txt, for deno run
# scripts/deno-notices.py (see its help), run scripts/third-party-notices.py (it refuses
# versions that differ), build and run
# scripts/image-test.sh. This copy is the "bundled" yt-dlp: administrators
# can install newer releases into /data from Settings, Video import tools (docs/VIDEO_TOOLS.md),
# and a newer bundled copy in a new image is used instead of an older installed one.
ARG YTDLP_VERSION=2026.12.06
ARG YTDLP_SHA256=72dc239eb5d7706361f166198753981d5353ef2d44672d0a5034a57ce595b26d
ARG DENO_VERSION=2.9.8
ARG DENO_SHA256_AMD64=e890975bc2549807bbcc0b584ffafda72cc7c93349dd99c80483dd784f6c4609
ARG DENO_SHA256_ARM64=d49596c20b9788cf8f5d8ddf644103d4bde56ed239753f0bdb92ba9361d51905
RUN set -eu; \
    apt-get update; \
    apt-get install -y --no-install-recommends ca-certificates curl unzip; \
    rm -rf /var/lib/apt/lists/*; \
    case "$TARGETARCH" in \
      amd64) deno_arch=x86_64; deno_sum="$DENO_SHA256_AMD64" ;; \
      arm64) deno_arch=aarch64; deno_sum="$DENO_SHA256_ARM64" ;; \
      *) echo "unsupported processor type: $TARGETARCH (amd64 and arm64 are built)" >&2; exit 1 ;; \
    esac; \
    mkdir /out; cd /tmp; \
    curl -fsSL -o yt-dlp "https://github.com/yt-dlp/yt-dlp/releases/download/${YTDLP_VERSION}/yt-dlp"; \
    echo "${YTDLP_SHA256}  yt-dlp" | sha256sum -c -; \
    install -m 0755 yt-dlp /out/yt-dlp; \
    curl -fsSL -o deno.zip "https://github.com/denoland/deno/releases/download/v${DENO_VERSION}/deno-${deno_arch}-unknown-linux-gnu.zip"; \
    echo "${deno_sum}  deno.zip" | sha256sum -c -; \
    unzip -q deno.zip deno; \
    install -m 0755 deno /out/deno

# ----- stage 2: the server, a release build -------------------------------------------------
FROM --platform=$BUILDPLATFORM ${RUST_IMAGE} AS build
ARG TARGETARCH
# The compiler for the other processor type, and its OpenSSL, when this is a cross build.
# /cross.env holds what cargo needs to know; it is read by the build step below.
RUN set -eu; \
    case "$TARGETARCH" in \
      amd64) rust=x86_64-unknown-linux-gnu; gnu=x86_64-linux-gnu; gcc_pkg=gcc-x86-64-linux-gnu ;; \
      arm64) rust=aarch64-unknown-linux-gnu; gnu=aarch64-linux-gnu; gcc_pkg=gcc-aarch64-linux-gnu ;; \
      *) echo "unsupported processor type: $TARGETARCH (amd64 and arm64 are built)" >&2; exit 1 ;; \
    esac; \
    echo "RUST_TARGET=$rust" > /cross.env; \
    if [ "$(dpkg --print-architecture)" != "$TARGETARCH" ]; then \
      dpkg --add-architecture "$TARGETARCH"; \
      apt-get update; \
      apt-get install -y --no-install-recommends "$gcc_pkg" "libc6-dev:$TARGETARCH" "libssl-dev:$TARGETARCH"; \
      rm -rf /var/lib/apt/lists/*; \
      rustup target add "$rust"; \
      var="$(echo "$rust" | tr 'a-z-' 'A-Z_')"; \
      { echo "CARGO_TARGET_${var}_LINKER=$gnu-gcc"; \
        echo "PKG_CONFIG_ALLOW_CROSS=1"; \
        echo "PKG_CONFIG_LIBDIR=/usr/lib/$gnu/pkgconfig:/usr/share/pkgconfig"; } >> /cross.env; \
    fi; \
    cat /cross.env
WORKDIR /src
# Only what the build reads (.dockerignore keeps the rest out, the .git directory included).
COPY Cargo.toml Cargo.lock build.rs ./
COPY src ./src
COPY migrations ./migrations
COPY migrations-sqlite ./migrations-sqlite
# The web UI is compiled into the binary (build.rs, src/routes.rs): the image holds no
# separate copy of it.
COPY static ./static
# The sample recipes the setup screen and the Import page offer (build.rs, src/service/samples.rs).
COPY samples ./samples
# Build identity (build.rs). There is no .git in the build, so the commit comes from here;
# without these the binary says "commit unknown".
ARG SIMMER_VERSION=unknown
ARG SIMMER_GIT_SHA=
ARG SIMMER_GIT_DIRTY=
ARG SIMMER_BUILD_TIME=
# The version has one home, Cargo.toml. A version given to the build (for the labels) that
# is not the one in Cargo.toml stops the build.
RUN set -eu; \
    in_toml="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)"; \
    if [ "$SIMMER_VERSION" != unknown ] && [ "$SIMMER_VERSION" != "$in_toml" ]; then \
      echo "SIMMER_VERSION=$SIMMER_VERSION, but Cargo.toml says $in_toml" >&2; exit 1; \
    fi
# The crates and the build directory are kept between builds on the same machine (cache
# mounts; BuildKit and buildah both have them), one build directory per processor type.
# That directory is shared by every checkout built on the machine, and cargo decides what is
# out of date by file times: a source file older than what another checkout left in the
# cache would count as built, and the binary could carry another commit's code or web UI.
# So the sources are made newer than anything in the cache first; the dependencies stay
# cached, the server itself and build.rs always run again.
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=simmer-target-${TARGETARCH},target=/src/target,sharing=locked \
    set -eu; \
    find Cargo.toml Cargo.lock build.rs src migrations migrations-sqlite static samples -exec touch -c {} +; \
    set -a; . /cross.env; set +a; \
    export SIMMER_GIT_SHA SIMMER_GIT_DIRTY SIMMER_BUILD_TIME; \
    cargo build --release --locked --bin simmer --target "$RUST_TARGET"; \
    install -D -m 0755 "target/$RUST_TARGET/release/simmer" /out/simmer

# ----- stage 3: what runs ---------------------------------------------------------------------
FROM ${DEBIAN_IMAGE} AS run
# What the server needs at run time, and nothing else:
#   ca-certificates   HTTPS to a git server, an AI endpoint, recipe web pages, LDAP over TLS
#   git               the recipe repository (also the local one)
#   openssh-client    a recipe repository reached over ssh
#   libssl3t64        TLS (the binary links the system's OpenSSL)
#   python3           runs yt-dlp
#   tini              process 1: passes signals on and collects the leftover processes of
#                     git, ssh and yt-dlp, which the server cannot do for them
# The user has a fixed number and no password. Nothing depends on its name: the image also
# runs under any other user id (`--user 12345:12345`) that owns the data directory.
# `apt-get upgrade` brings the base image's own packages up to the current security updates,
# however old the cached debian:trixie-slim is on the machine that builds.
RUN set -eu; \
    apt-get update; \
    apt-get upgrade -y --no-install-recommends; \
    apt-get install -y --no-install-recommends ca-certificates git openssh-client libssl3t64 python3 tini; \
    # Every Debian package in the image, with its exact version and source package: what the
    # written offer of source code in THIRD_PARTY_NOTICES.txt refers to.
    install -d /usr/share/doc/simmer; \
    dpkg-query -W -f='${binary:Package} ${Version} (source: ${source:Package} ${source:Version})\n' \
      | sort > /usr/share/doc/simmer/debian-packages.txt; \
    rm -rf /var/lib/apt/lists/* /var/log/apt /var/log/dpkg.log /var/cache/debconf/*-old; \
    groupadd --gid 10001 simmer; \
    useradd --uid 10001 --gid 10001 --home-dir /data --no-create-home --shell /usr/sbin/nologin simmer; \
    install -d -o 10001 -g 10001 -m 0750 /data; \
    # git refuses a repository that belongs to another user. The only repositories in this
    # container are the server's own, and the server itself refuses to start as a user who
    # does not own them, so the check is switched off rather than left to trip on the way a
    # host presents a mounted folder.
    git config --system --add safe.directory '*'
COPY --from=downloads /out/yt-dlp /out/deno /usr/local/bin/
COPY --from=build /out/simmer /usr/local/bin/simmer
# Simmer's license and the notices of everything else the image holds (scripts/third-party-notices.py
# writes the file, scripts/deno-notices.py the one for what the deno binary contains; the Debian
# packages keep theirs in /usr/share/doc/<package>/copyright).
COPY LICENSE THIRD_PARTY_NOTICES.txt THIRD_PARTY_NOTICES-deno.txt /usr/share/doc/simmer/

# Everything the server writes goes to /data: the settings file, the SQLite database, the
# recipe repository, the copies made before an upgrade. Mount a volume or a folder there.
#   HOME             for git and ssh; /data so that it is writable under any user id and
#                    keys put in /data/.ssh are found by the image's own user
#   XDG_CACHE_HOME   yt-dlp's and deno's caches, which need not survive a restart
#   SIMMER_DRAFT_VIDEO_YTDLP   where yt-dlp is; video links also need the AI features
#                    switched on, so this alone turns nothing on
ENV SIMMER_DATA_DIR=/data \
    HOME=/data \
    XDG_CACHE_HOME=/tmp/.cache \
    SIMMER_DRAFT_VIDEO_YTDLP=/usr/local/bin/yt-dlp
VOLUME /data
WORKDIR /data
USER 10001:10001
EXPOSE 8080
STOPSIGNAL SIGTERM
# `simmer healthcheck` asks the server in this container for /ready (no curl needed).
# Podman keeps this only when the image is built with --format docker.
HEALTHCHECK --interval=15s --timeout=5s --start-period=60s --retries=3 CMD ["simmer", "healthcheck"]
# `docker run IMAGE` serves; `docker run IMAGE check-config` (or any other subcommand, or
# --version) runs that instead.
ENTRYPOINT ["tini", "--", "simmer"]
CMD ["serve"]

ARG SIMMER_VERSION=unknown
ARG SIMMER_GIT_SHA=unknown
ARG SIMMER_BUILD_TIME=unknown
# licenses: Simmer's own work, its code (MIT) and the sample recipes built into it (CC0-1.0).
# The other parts of the image keep their own licenses: /usr/share/doc/simmer/THIRD_PARTY_NOTICES.txt.
LABEL org.opencontainers.image.title="Simmer" \
      org.opencontainers.image.description="A recipe server for Cooklang recipes kept in git, with a web UI" \
      org.opencontainers.image.source="https://github.com/kopper42/simmer" \
      org.opencontainers.image.url="https://github.com/kopper42/simmer" \
      org.opencontainers.image.licenses="MIT AND CC0-1.0" \
      org.opencontainers.image.version="${SIMMER_VERSION}" \
      org.opencontainers.image.revision="${SIMMER_GIT_SHA}" \
      org.opencontainers.image.created="${SIMMER_BUILD_TIME}"
