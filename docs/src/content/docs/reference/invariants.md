---
title: Invariants
description: What "working" means for the platform, checked from outside, continuously.
---

A check that confirms a system is running is not a check that it works. A node can be `Ready`
while nothing can reach its kubelet; a host's `Provider` can say `Ready` while its process
crashloops on an expired token; a worker VM can boot, get its join data and never join, with
nothing saying so for a day. All three happened here. `tools/invariants` is the answer: a small
Rust tool that asserts, from outside, the things the platform claims.

```sh
cd tools/invariants && cargo run -- --kubeconfig ~/.kube/homelab-mgmt.kubeconfig
cargo run -- --host --host-config ../../bootstrap/host/hosts/k0s-gpu-01.env   # on the host, as root
cargo run -- --only posture --json                                            # for a timer to record
```

It checks the management cluster, **every workload cluster Cluster API knows about** (through
the kubeconfig Secret Cluster API keeps for each), and optionally the hypervisor host it runs on.
Exit status 0 means every asserted invariant holds.

## What it asserts

| Scope | Invariant | Written against |
|---|---|---|
| every cluster | nodes Ready (zero nodes fails) | |
| every cluster | every pod healthy **per container**; every DaemonSet fully ready | a Running pod with a crashlooping container; a half-rolled DaemonSet |
| management | every Flux Kustomization Ready or mid-reconcile; suspended in git reported, not counted; **suspended by hand fails** (who set `spec.suspend`, from managedFields) | three Kustomizations left suspended after an experiment: nothing from git reached the cluster for three days, every one still Ready |
| management | every host's banlieue `Provider` Ready **and** its heartbeat alive | the 401 crashloop behind a `Ready` Provider |
| management | the config artifact signature-verified against the pinned identity | |
| workload | every Cluster API `Machine` became a Node within 30 min | the worker that never joined, for 23 h |
| workload | as many Ready nodes as the MachineDeployments declare, counted in the workload cluster | |
| workload | the API server reaches every kubelet (`nodes/<n>/proxy/healthz`) | konnectivity down: logs, exec and port-forward hang on a Ready node |
| every cluster | Pod Security enforced on every namespace; anything below `restricted` is a recorded decision | |
| every cluster | default-deny NetworkPolicy in every namespace (`egress: [{}]` doesn't count) | |
| every cluster | cluster-admin held only by decided subjects | |
| host | the GPU's functions on `vfio-pci` | |
| host | the provider's token has life left | the same 401 crashloop |
| host | no VM OOM-killed inside banlieue's slices since the last run (kernel log) | a 3 GiB worker in a 2 GiB guest slice, killed every few minutes; all anything else saw was konnectivity never settling |
| host | the management node VM and the provider running, the boot-time heal enabled, no failed units | the management VM that couldn't start after a power cut |

Lines come in three kinds: `[PASS]` and `[FAIL]` are counted; `[ -- ]` is information that can't
fail (a suspended Kustomization, a check with nothing to check) and is never counted, so it can't
raise the number that holds.

## On a timer

Released like everything else that reaches a host: a tag `invariants-v<version>` builds a static
x86_64 binary in CI, signs it with cosign keyless and publishes it with a checksum
(`.github/workflows/invariants-release.yaml`). `bootstrap-mgmt.sh invariants` installs the pinned
version by checksum and a systemd timer that runs it every 30 minutes, as root (it reads the
provider's token) with the operator's kubeconfig; `journalctl -u invariants` has every run. A
failing invariant is a finding in the journal, not a failed unit, so the checker never reports
itself.

## Decisions live in code

Every exception has a reason, in `tools/invariants/src/expected.rs`: which namespaces may run
below `restricted` and how far (only `kube-system`, and `banlieue-system` because hosted control
planes run there), which namespace stays unlabelled on purpose, which are exempt from
default-deny, who may hold cluster-admin. Changing one is a reviewed change, and anything not
listed is a finding.

## What it changed

- **Pod Security on every namespace.** Each level was chosen with `kubectl label --dry-run=server`,
  which lists every running pod a level would reject: `restricted` everywhere except
  `kube-system` (host networking) and `banlieue-system`; k0smotron needed one patch (a
  `seccompProfile`) to get there. The namespaces the API server creates get their labels from
  `cluster-addons/baseline`, which every cluster gets.
- **One object, one owner.** `flux-system` is labelled through its owner, the FluxInstance;
  `k0s-autopilot`, owned by k0s's own applier, stays unlabelled by recorded decision. A second
  owner on a Namespace is how Invariant Platform's ADR-191 outage started.
- **No dormant cluster-admin.** The Flux distribution's reconciler binding named
  `helm-controller`, which isn't installed; a FluxInstance patch removes it.
- **Default-deny where nothing runs.** The platform namespaces (cert-manager, Cluster API,
  k0smotron, banlieue) still need their own allow rules first, so they're the open finding.
- **Break-glass SSH on workers.** The konnectivity finding couldn't be debugged through the API
  server (logs and exec use the tunnel that was down), so workers now accept the operator's keys.

## Where it stands

The first runs against the example deployment: 8 of 16 hold. The failures are the point:

- **Known gaps, now measured:** no Pod Security labels or default-deny NetworkPolicies yet, and a
  leftover `helm-controller` cluster-admin binding from before Helm was dropped.
- **A real defect nothing else reported:** the workload cluster's konnectivity agent was
  crashlooping, so the API server couldn't reach the worker's kubelet, on a node every other
  signal called healthy.
- **Contention, caught in the act:** a compile running on the hypervisor host starved the
  management VM of IO; Cluster API's and k0smotron's controllers lost their leader leases and
  crashlooped. Builds don't belong on a hypervisor host, or only in a cgroup that can't starve it.

## Credit

The approach is [Invariant Platform](https://invariant-platform.io)'s: its provisioner's
`substrate verify` and `posture-check`. Its shape (decisions as pure functions over
`kubectl -o json`, so fixtures can exercise the states a healthy cluster never reaches; held /
failed / info, with only the first two counted; every check written against a failure that
actually happened) and parts of its posture checks are adapted from its code (MIT), and credited
in the source. The checks specific to this architecture (banlieue hosts, Cluster API machines,
hosted control planes, the hypervisor host) are new.
