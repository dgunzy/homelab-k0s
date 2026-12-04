#!/usr/bin/env bash
# Fetch the banlieue host binary of the pinned main build for a hypervisor
# host, verify it, and copy it there. A release is downloaded by the host
# itself (prepare-host.sh); a CI run's artifact needs GitHub auth, which the
# host doesn't have, so it comes through a workstation that does.
#
#   ./hack/banlieue-host-binary.sh ops@k0s-gpu-01.local
#   # then, on the host:
#   sudo BANLIEUE_TARBALL=~/banlieue-linux-amd64.tar.gz ./bootstrap/host/prepare-host.sh
#
# Verifies the cosign keyless signature (banlieue's build.yaml on main) and the
# checksum prepare-host.sh pins, which the host checks again.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
dest="${1:?usage: $0 <user@host>}"
pin() { sed -n "s/^$1=\"\([^\"]*\)\".*/\1/p" "$2"; }
run="$(pin BANLIEUE_RUN "$root/hack/vendor.sh")"
sum="$(pin BANLIEUE_SHA256 "$root/bootstrap/host/prepare-host.sh")"
[[ -n "$run" ]] || { echo "hack/vendor.sh pins a banlieue release: prepare-host.sh downloads it" >&2; exit 1; }

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
gh run download "$run" -R firestoned/banlieue -n banlieue-linux-amd64-signed -D "$tmp"
f="$tmp/banlieue-linux-amd64.tar.gz"
cosign verify-blob --bundle "$f.bundle" \
  --certificate-identity https://github.com/firestoned/banlieue/.github/workflows/build.yaml@refs/heads/main \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com "$f"
echo "$sum  $f" | shasum -a 256 -c -
scp -q "$f" "$dest:banlieue-linux-amd64.tar.gz"
echo "==> $dest:~/banlieue-linux-amd64.tar.gz (run $run, sha256 $sum)"
