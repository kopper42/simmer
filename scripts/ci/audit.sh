#!/usr/bin/env bash
# Known vulnerabilities in the Rust dependencies (cargo audit, RustSec database) and in the
# container image (Trivy: Debian packages and the bundled binaries).
#
# Usage: scripts/ci/audit.sh deps            needs cargo; installs cargo-audit if missing
#        scripts/ci/audit.sh image IMAGE     needs docker; runs Trivy from its image
#
# Policy (docs/CI.md, "Vulnerability checks"): findings do not block a pull request. The
# audit workflow runs weekly and by hand, and a release needs a passing run of both checks
# on the release commit. An accepted finding goes, with its reason, into .cargo/audit.toml
# (crates) or .trivyignore (image). A clean result is not a security audit: it only says that
# no published advisory matches.
set -euo pipefail
cd "$(dirname "$0")/../.."
CARGO_AUDIT_VERSION=0.23.0
TRIVY_IMAGE=aquasec/trivy:0.77.0
docker="${DOCKER:-docker}"

case "${1:-}" in
  deps)
    if ! cargo audit --version >/dev/null 2>&1; then
      echo "audit: installing cargo-audit $CARGO_AUDIT_VERSION"
      cargo install --locked --quiet cargo-audit --version "$CARGO_AUDIT_VERSION"
    fi
    cargo audit --version
    # .cargo/audit.toml holds the accepted advisories with their reasons.
    cargo audit --deny warnings
    ;;
  image)
    image="${2:?usage: scripts/ci/audit.sh image IMAGE}"
    "$docker" run --rm -v /var/run/docker.sock:/var/run/docker.sock -v "$PWD/.trivyignore:/.trivyignore:ro" \
      "$TRIVY_IMAGE" image --quiet --scanners vuln --severity HIGH,CRITICAL --ignore-unfixed \
      --ignorefile /.trivyignore --exit-code 1 "$image"
    ;;
  *) echo "usage: scripts/ci/audit.sh deps | image IMAGE" >&2; exit 2 ;;
esac
