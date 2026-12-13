# Debian 13 with what the operational scripts and the release binary need at run time, plus
# shellcheck. Used by dev/test-scripts-docker.sh. The runtime packages mirror production
# (docs/OPERATIONS.md, "Runtime packages"): libssl3t64, ca-certificates, git, openssh-client.
FROM debian:trixie-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      bash ca-certificates curl git openssh-client libssl3t64 postgresql-client shellcheck util-linux procps \
 && rm -rf /var/lib/apt/lists/*
