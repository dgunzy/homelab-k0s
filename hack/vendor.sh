#!/usr/bin/env bash
# Vendor the raw release manifests of every cluster add-on into
# infrastructure/<component>/, and regenerate the JSON schemas CI validates
# banlieue's custom resources against (schemas/).
#
# No Helm: each project's own install manifest, committed as released, so a
# version bump is a reviewable diff and the OCI artifact Flux pulls is
# self-contained (no remote bases fetched at reconcile time).
#
#   ./hack/vendor.sh            # re-vendor everything at the pins below
#
# To upgrade: change a pin, run this, review the diff, commit.
# Idempotent: re-running at the same pins produces no diff.
set -euo pipefail

# --- Pins ---------------------------------------------------------------------
CERT_MANAGER_VERSION="v1.21.3"
CAPI_VERSION="v1.14.4"            # Cluster API core, v1beta2 contract
K0SMOTRON_VERSION="v2.3.1"        # bootstrap + control plane providers, v1beta2 contract
# banlieue: a release, checksums from its signed checksums.sha256. Keep in
# step with prepare-host.sh (host binary) and bootstrap-mgmt.sh. To run a
# build of its main branch instead (as for GPU passthrough before v0.7.4):
# BANLIEUE_VERSION=main, the commit, its CI run (manifests artifact, kept 90
# days), its sha-<short> image digest and the artifact checksums.
BANLIEUE_VERSION="v0.7.6"
BANLIEUE_COMMIT=""
BANLIEUE_RUN=""                   # empty: a release
BANLIEUE_IMAGE_DIGEST=""          # main builds only; releases pin their image by digest themselves
BANLIEUE_COMPONENTS_SHA256="ea180897633e29cb4b60d92ac5c1b919ef7472ae03cd87ded455ebe42a6a2929"
BANLIEUE_CRDS_SHA256="f076acd72a834eaa4e7b2be576d9679c85b38e5db9708f5a9c68c6d3e2c2f7a7"
BANLIEUE_ADMISSION_SHA256="42c9be828fc24cecae3ba9c7dd569e4e26f50e5a4797554ddc07d7060886a5f0"
# Workload-cluster add-ons (cluster-addons/), applied into workload clusters.
GPU_OPERATOR_VERSION="v26.7.2"
GPU_OPERATOR_CHART_SHA256="a94a88628a90fac1df8d47469baf14dd352126553f30fd1ecd8e182516ae1bf6"

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

log() { printf '==> %s\n' "$*"; }

# fetch <url> <dest> [sha256] [filter]: download, optionally verify, optionally
# run <filter> on the raw file, and write <dest> with a provenance header.
fetch() {
  local url="$1" dest="$2" sum="${3:-}" filter="${4:-}" got
  curl -fsSL -o "$tmp/dl" "$url"
  # A CI artifact unpacked under $tmp: record where it came from instead.
  url="${url/#file:\/\/$tmp\/banlieue-main/https://github.com/firestoned/banlieue/actions/runs/$BANLIEUE_RUN release-manifests}"
  got="$(shasum -a 256 "$tmp/dl" | awk '{print $1}')"
  if [[ -n "$sum" && "$got" != "$sum" ]]; then
    echo "checksum mismatch for $url: want $sum, got $got" >&2; exit 1
  fi
  [[ -n "$filter" ]] && "$filter" "$tmp/dl"
  mkdir -p "$(dirname "$dest")"
  { printf '# Vendored by hack/vendor.sh. Do not edit; change the pin and re-run.\n'
    printf '# Source: %s\n# sha256 (as released): %s\n' "$url" "$got"
    [[ -n "$filter" ]] && printf '# Filtered: %s\n' "$filter"
    cat "$tmp/dl"; } > "$dest"
  log "$(basename "$(dirname "$dest")")/$(basename "$dest") <- $url"
}

# drop_kinds <file> <kind>...: remove documents of the given kinds from a
# downloaded manifest, before the provenance header is added.
drop_kinds() {
  python3 -I - "$@" <<'PY'
import re, sys
path, kinds = sys.argv[1], set(sys.argv[2:])
docs = re.split(r"(?m)^---[ \t]*\n", open(path).read())
def kind(d):
    m = re.search(r"(?m)^kind:[ \t]*(\S+)[ \t]*$", d)
    return m.group(1) if m else None
keep = [d for d in docs if d.strip() and kind(d) not in kinds]
open(path, "w").write("---\n" + "---\n".join(keep))
PY
}

# Two manifests applied together that each declare the same Namespace, which
# kustomize rejects as a duplicate; the kustomization declares it once instead.
drop_namespaces() { drop_kinds "$1" Namespace; }

gh_dl() { printf 'https://github.com/%s/releases/download/%s/%s' "$1" "$2" "$3"; }

fetch "$(gh_dl cert-manager/cert-manager "$CERT_MANAGER_VERSION" cert-manager.yaml)" \
  "$root/infrastructure/cert-manager/cert-manager.yaml"

fetch "$(gh_dl kubernetes-sigs/cluster-api "$CAPI_VERSION" core-components.yaml)" \
  "$root/infrastructure/cluster-api/core-components.yaml"

fetch "$(gh_dl k0sproject/k0smotron "$K0SMOTRON_VERSION" bootstrap-components.yaml)" \
  "$root/infrastructure/k0smotron/bootstrap-components.yaml" "" drop_namespaces
fetch "$(gh_dl k0sproject/k0smotron "$K0SMOTRON_VERSION" control-plane-components.yaml)" \
  "$root/infrastructure/k0smotron/control-plane-components.yaml" "" drop_namespaces

# banlieue_url <file>: the release asset, or (main) a file:// URL into the
# pinned CI run's release-manifests artifact (gh, authenticated as you).
banlieue_url() {
  if [[ -z "$BANLIEUE_RUN" ]]; then gh_dl firestoned/banlieue "$BANLIEUE_VERSION" "$1"; return; fi
  if [[ ! -d "$tmp/banlieue-main" ]]; then
    gh run download "$BANLIEUE_RUN" -R firestoned/banlieue -n release-manifests -D "$tmp/banlieue-main"
  fi
  printf 'file://%s/%s' "$tmp/banlieue-main" "$1"
}

# A main build renders its manifests with the workspace's version tag, which
# names a release image, not this commit's. Pin every banlieue image to the
# commit's image by digest, the way a release pins its own (ADR-0103).
banlieue_pin_image() {
  [[ -z "$BANLIEUE_RUN" ]] && return
  TAG="sha-${BANLIEUE_COMMIT:0:7}" DIGEST="$BANLIEUE_IMAGE_DIGEST" perl -pi -e '
    s{(image: ghcr\.io/firestoned/banlieue):v[0-9.]+$}{$1:$ENV{TAG}\@$ENV{DIGEST}};
    s{^(    tag:) v[0-9.]+$}{$1 $ENV{TAG}\n    digest: $ENV{DIGEST}};' "$1"
  ! grep -qE 'ghcr\.io/firestoned/banlieue:v|^    tag: v' "$1" \
    || { echo "banlieue_pin_image: an image is still on a version tag" >&2; exit 1; }
}

fetch "$(banlieue_url infrastructure-components.yaml)" \
  "$root/infrastructure/banlieue/infrastructure-components.yaml" "$BANLIEUE_COMPONENTS_SHA256" banlieue_pin_image
# ValidatingAdmissionPolicies (banlieue ADR-0007), e.g. a VirtualMachine may
# only reference user-data its creator could read itself (ADR-0042).
fetch "$(banlieue_url admission-policies.yaml)" \
  "$root/infrastructure/banlieue/admission-policies.yaml" "$BANLIEUE_ADMISSION_SHA256"

# The flux-schema catalog's banlieue schemas trail the build we run: extract its CRDs'
# schemas so CI can validate Provider, VMImage, VirtualMachine, ...
log "schemas/ <- banlieue $BANLIEUE_VERSION crds.yaml"
curl -fsSL -o "$tmp/crds.yaml" "$(banlieue_url crds.yaml)"
[[ "$(shasum -a 256 "$tmp/crds.yaml" | awk '{print $1}')" == "$BANLIEUE_CRDS_SHA256" ]] \
  || { echo "checksum mismatch for banlieue crds.yaml" >&2; exit 1; }
rm -rf "$root/schemas/banlieue.io" "$root/schemas/infrastructure.banlieue.io"
flux schema extract crd -d "$root/schemas" "$tmp/crds.yaml" >/dev/null

# NVIDIA ships the GPU Operator only as a Helm chart, so it is rendered here,
# once, at the pinned version with hack/values/gpu-operator.yaml: the cluster
# still gets plain manifests and no Helm runs anywhere at reconcile time.
# --no-hooks drops Helm's lifecycle Jobs (CRD upgrade, cleanup on uninstall):
# the CRDs are rendered in (--include-crds) and Flux prunes on removal.
log "cluster-addons/gpu-operator <- NVIDIA GPU Operator $GPU_OPERATOR_VERSION chart"
curl -fsSL -o "$tmp/gpu-operator.tgz" \
  "https://helm.ngc.nvidia.com/nvidia/charts/gpu-operator-$GPU_OPERATOR_VERSION.tgz"
[[ "$(shasum -a 256 "$tmp/gpu-operator.tgz" | awk '{print $1}')" == "$GPU_OPERATOR_CHART_SHA256" ]] \
  || { echo "checksum mismatch for gpu-operator chart" >&2; exit 1; }
{ printf '# Vendored by hack/vendor.sh. Do not edit; change the pin or values and re-run.\n'
  printf '# Source: NVIDIA GPU Operator %s Helm chart (sha256 %s),\n' "$GPU_OPERATOR_VERSION" "$GPU_OPERATOR_CHART_SHA256"
  printf '# rendered with hack/values/gpu-operator.yaml (helm template --include-crds --no-hooks).\n'
  helm template gpu-operator "$tmp/gpu-operator.tgz" --namespace gpu-operator \
    --include-crds --no-hooks --kube-version 1.37.2 \
    --values "$root/hack/values/gpu-operator.yaml"; } \
  > "$root/cluster-addons/gpu-operator/gpu-operator.yaml"

log "Done. Review with: git diff --stat infrastructure cluster-addons schemas"
