#!/bin/bash
# DEPRECATED. This used to build on the production container (cargo build --release inside
# /opt/simmer), overwrite the running binary and restart, with no record of the commit
# and no way back. It is kept only so that old instructions fail loudly instead of doing that.
#
# The release flow is now (docs/OPERATIONS.md):
#   on the development machine:  scripts/build-release.sh        -> dist/simmer-<sha>.tar.gz
#   copy the .tar.gz and its .sha256 to the server, then as root:
#     /opt/simmer/current/scripts/install-release.sh /root/simmer-<sha>.tar.gz
#   to go back:                    /opt/simmer/current/scripts/rollback.sh
echo "scripts/deploy.sh is deprecated and does nothing. Build with scripts/build-release.sh on the" >&2
echo "development machine and install with scripts/install-release.sh; see docs/OPERATIONS.md." >&2
exit 1
