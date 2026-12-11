#!/usr/bin/env bash
# Create Agent Substrate's key material and cluster-derived settings in a
# workload cluster, once: what its installer makes outside its manifests,
# which Flux applies (cluster-addons/substrate). Runs the installer's own
# `create` steps from the pinned release source, so the formats are its own,
# and never prints or stores a key. Run from a workstation with Go and the
# cluster's context, after Flux has applied cluster-addons/substrate:
#
#   ./bootstrap/cluster/substrate-bootstrap.sh            # context homelab-ai-01
#
# Idempotent, and careful to be: the installer's `create` steps regenerate,
# so anything that already exists is skipped. A rotation is a deliberate
# delete-then-run, not a re-run.
set -euo pipefail

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
pin() { sed -n "s/^$1=\"\([^\"]*\)\".*/\1/p" "$repo/hack/vendor.sh"; }
version="$(pin SUBSTRATE_VERSION)"; commit="$(pin SUBSTRATE_COMMIT)"
config="$repo/bootstrap/cluster/substrate-install.yaml"
context="$(sed -n 's/^context: *//p' "$config")"
ns="$(sed -n 's/^namespace: *//p' "$config")"
podcert_ns=podcertificate-controller-system

log() { printf '==> %s\n' "$*"; }
die() { printf 'ERROR: %s\n' "$*" >&2; exit 1; }
command -v go >/dev/null || die "needs Go (the installer is run from source)"
k() { kubectl --context "$context" "$@"; }
k get ns "$ns" "$podcert_ns" >/dev/null || die "Flux hasn't applied cluster-addons/substrate to $context yet"

src="$HOME/.cache/homelab/substrate-$version"
if [[ ! -d "$src/.git" ]]; then
  log "Fetching Agent Substrate $version"
  git clone -q --depth 1 --branch "$version" https://github.com/agent-substrate/substrate "$src"
fi
[[ "$(git -C "$src" rev-parse HEAD)" == "$commit" ]] || die "$src is not $version ($commit)"

# The installer reads ambient variables (PROJECT_ID, CLUSTER_NAME, ...); only
# the document and the kubeconfig speak here.
ate_setup() {
  (cd "$src" && env -i HOME="$HOME" PATH="$PATH" KUBECONFIG="${KUBECONFIG:-$HOME/.kube/config}" \
    GOPATH="$(go env GOPATH)" GOCACHE="$(go env GOCACHE)" GOMODCACHE="$(go env GOMODCACHE)" \
    go run ./cmd/ate-setup --config "$config" --no-report-defaults "$@")
}
has_secret() { k -n "$1" get secret "$2" >/dev/null 2>&1; }
has_configmap() { k -n "$1" get configmap "$2" >/dev/null 2>&1; }

# create <step> <namespace/kind/name>...: run the step unless all exist.
create() {
  local step="$1" obj missing=0; shift
  for obj in "$@"; do
    IFS=/ read -r n kind name <<<"$obj"
    if [[ "$kind" == secret ]]; then has_secret "$n" "$name" || missing=1
    else has_configmap "$n" "$name" || missing=1; fi
  done
  if (( missing )); then
    log "create $step"
    ate_setup create "$step"
  else
    log "$step: exists, kept"
  fi
}

create jwt-authority-pool            "$ns/secret/actor-id-jwt-pool"
create actor-id-ca-pool              "$ns/secret/actor-id-ca-pool"
create actor-id-ca-certs             "$ns/secret/actor-id-ca-certs"
create egress-mitm-ca-pool           "$ns/secret/egress-mitm-ca-pool"
create podcertificate-controller-cas "$podcert_ns/secret/service-dns-ca-pool" \
                                     "$podcert_ns/secret/pod-identity-ca-pool" "$podcert_ns/secret/postgres-ca-pool"
create api-server-env-vars           "$ns/configmap/ate-api-server-envvars" "$ns/secret/ate-api-server-secret-envvars"
create api-authentication-config     "$ns/configmap/ate-api-authentication"
create api-config                    "$ns/configmap/ate-api-config"
# The bundled PostgreSQL's roles and grants. The installer runs its setup
# script through psql in postgres-0 after the rollout (cmd/ate-setup
# setupBundledPostgres); `deploy postgres` would too, but under the Kind
# profile it insists on a local Docker. So the same thing, from the same
# pinned source: BEGIN; setup.sql; COMMIT; with postgressetup's variables
# (certificate authentication: no passwords). Idempotent, so it runs every
# time.
log "Waiting for postgres-0 (it needs the pod certificates)"
k -n "$ns" rollout status statefulset/postgres --timeout=15m
log "PostgreSQL roles and grants (pkg/postgressetup)"
{ echo 'BEGIN;'; cat "$src/pkg/postgressetup/setup.sql"; echo; echo 'COMMIT;'; } |
  k -n "$ns" exec -i postgres-0 -c postgres -- psql --no-psqlrc --set=ON_ERROR_STOP=1 \
    --username postgres --dbname atepg \
    --set=substrate_schema=substrate \
    --set=substrate_owner_role=substrate_owner --set=substrate_owner_user=substrate_owner_user \
    --set=substrate_owner_password= \
    --set=substrate_readwrite_role=substrate_readwrite --set=substrate_readwrite_user=substrate_readwrite_user \
    --set=substrate_readwrite_password= >/dev/null
log "Done. Flux's ai-01-substrate goes Ready once its pods start: flux get ks -n banlieue-system"
