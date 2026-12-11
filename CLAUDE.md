# GPU Platform Blueprint (repo: homelab-k0s)

A **reference architecture** for GPU inference and sandboxed AI agents on Kubernetes, built the
way GPU platforms are: bare-metal **hypervisor hosts** (Cloud Hypervisor via banlieue, GPUs passed
through with VFIO), a small **management cluster** (Flux Operator, Cluster API, k0smotron,
banlieue), **hosted control planes** and node pools of VMs for one or more **workload clusters**
(inference and agents together or split), and **gitless GitOps** from a signed OCI artifact.
Treat it like a real platform: declarative, reproducible, versioned, scalable beyond one host.

The repo is the architecture; my desktop is just the **example deployment** (one host). Keep
host-specific details in `bootstrap/host/hosts/<host>.env`, `helpers/` and the docs'
"Example deployment" section, not in the architecture pages or generic scripts.

Docs site: `docs/` (Astro Starlight under Bun, published to GitHub Pages by
`.github/workflows/docs.yaml`). The docs are the design record: update them with changes.

## Example deployment: the one host today

- Desktop "k0s-gpu-01" (config: `bootstrap/host/hosts/k0s-gpu-01.env`): i7-8700 (6c/12t), 16 GB RAM (2× 8 GB in the DIMM2 slots; DIMM1 slots
  free, upgrade undecided), RTX 2070 (Turing TU106, 8 GB VRAM, compute capability 7.5).
  Dual-boots with Windows.
- Linux distro: Ubuntu Server 24.04.5 LTS, installed via autoinstall (`helpers/os-install/`).
- Disks: Linux owns **only** the ADATA SU650 240 GB SSD (own ESP + LVM). The WD 1 TB SSD is
  Windows; the WD 1 TB HDD is unused (candidate for Linux bulk storage later; ask first).
- Network: **wired, 1 Gbps** (Intel I219-V, `eno2`, to a mesh node; since 2026-12-04), with
  **Wi-Fi as fallback** (Intel AC 9461, `wlo1`): both DHCP from the mesh router, which sits behind
  the ISP router (double NAT, no static routes). netplan prefers the wire (route metric 100 vs
  600); the VM NAT follows whichever is up.
- Firmware: UEFI, Secure Boot off, BitLocker off, **VT-x and VT-d on**.
- The 2070 is the only display device (iGPU hidden), so the host is headless once VFIO owns it.
- A Dell PowerEdge R610 (no GPU, old CPUs) may join later as a second CPU-only hypervisor host.
  Don't assume it exists yet.

## Hard rules

- **Never touch the Windows install.** Do not modify, format, or resize partitions, the EFI system
  partition, or boot entries without asking me first and showing the exact command.
- Anything destructive (disks, `k0s reset`, deleting VMs/PVs/namespaces) needs explicit confirmation.
- Scripts must be idempotent and safe to re-run. Use `set -euo pipefail` in bash.
- Pin versions (OS image, cloud images, NVIDIA driver branch, k0s, banlieue, add-on manifests,
  images) with checksums where a download is involved. No `latest`. **One deliberate exception:**
  Flux itself (`FluxInstance` `distribution.version: "2.x"`) and the Flux Operator follow the
  latest release from their signed distribution artifact. It's a test cluster; I chose this.
- **No Helm / HelmReleases.** Add-ons are their projects' raw release manifests, vendored by
  `hack/vendor.sh` at pinned versions, applied by Flux Kustomizations. No CAPI Operator or
  clusterctl either: Flux `postBuild` substitution resolves clusterctl `${VAR:=default}` placeholders.
  A project that ships only a Helm chart (NVIDIA GPU Operator) is rendered once by `hack/vendor.sh`
  (`helm template`, pinned chart checksum, values in `hack/values/`, `--no-hooks`) and committed as
  plain manifests: no Helm runs in any cluster.
- No secrets in git. Plan is SOPS + age once Flux is in place.
- Don't execute scripts from downloaded third-party repos to explore them; read them.

## Repo layout (target: keep to this as it grows)

```
bootstrap/        everything before Flux
  host/           hypervisor host prep, per-host configs (hosts/<host>.env), GPU smoke VM, VM image seeding
  node/           in-VM prep (GPU worker driver)
  cluster/        management cluster: mgmt.env + bootstrap-mgmt.sh (wraps banlieue's pinned script)
clusters/homelab/ Flux entry point: FluxInstance, flux-operator self-update, add-on Kustomizations
infrastructure/   vendored add-on manifests, one dir each: cert-manager, cluster-api, k0smotron,
                  banlieue, hosts (banlieue Providers); later gpu-operator, monitoring, kueue
workload-clusters/<name>/  Cluster API definition of a workload cluster (Cluster, K0smotronControlPlane,
                  one MachineDeployment + templates per pool, MachineHealthChecks, and addons.yaml:
                  Flux Kustomizations that apply cluster-addons/ INTO it via its CAPI kubeconfig
                  Secret, hub and spoke); Flux: clusters/homelab/workload-clusters.yaml
cluster-addons/   add-ons applied into clusters: baseline (namespace PSA + default-deny; mgmt gets it via
                  infrastructure/namespaces), gpu-operator, inference (Ollama on
                  the gpu pool, local PV), inference-model (pinned model: pull, ID check, completion, 100% GPU),
                  local-path (default StorageClass), substrate (Agent Substrate v1.0.1, rendered by
                  hack/vendor.sh; its keys come from bootstrap/cluster/substrate-bootstrap.sh, never git)
tools/invariants/ Rust CLI: checks mgmt, every CAPI workload cluster and the host (docs: reference/invariants).
                  Pure checks over kubectl JSON; expected.rs holds decided exceptions with reasons.
                  Approach and parts of the code adapted from Invariant Platform (MIT), credited.
hack/vendor.sh    pins + re-vendoring of infrastructure/, cluster-addons/ and schemas/;
                  hack/values/ holds chart values for chart-only projects
schemas/          JSON schemas for CRDs missing from the flux-schema catalog (banlieue)
.github/workflows validate (flux-schema + shellcheck), publish (signed OCI artifact), docs (Pages)
docs/             the docs site (Astro Starlight + React Flow diagrams, Bun); content in docs/src/content/docs/
helpers/          optional, example-host specific: os-install (USB autoinstall from Windows), dual-boot
notes/            gitignored personal notes: upstream (banlieue) issue drafts, specs, tracking
```

## GitOps (docs: architecture/gitops)

- Gitless: CI pushes the repo as an OCI artifact `ghcr.io/dgunzy/homelab-k0s-manifests`
  (`:<short-sha>` and `:latest`), signed with cosign keyless; the FluxInstance verifies the
  signature (identity: `publish.yaml` on `main`) and syncs `clusters/homelab`.
- Validate locally before pushing: `flux schema validate --config .fluxschema.yml <dir>` for
  `clusters/homelab` and each `infrastructure/*` dir. CI runs the same via the flux-schema action.
- To bump an add-on: change its pin in `hack/vendor.sh`, run it, review the diff. banlieue's
  version also lives in `prepare-host.sh` and `bootstrap-mgmt.sh`; keep the three in step.
- Never enable `postBuild` substitution on banlieue's Kustomization (literal `${FQDN}` templates).
- banlieue VMs on the Cloud Hypervisor host must be in `banlieue-system` (VMs only schedule onto
  Providers in their own namespace; External Providers live there). Images are raw `BackingFile`s
  placed by `bootstrap/host/seed-vm-images.sh`; catalog in `infrastructure/vm-catalog/`.
- Use `providers.banlieue.io`, not `provider`, with kubectl (Cluster API has a `Provider` kind too).
- External (CH) Providers must live in `banlieue-system` (only there may the operator grant host
  token renewal), so CAPI clusters on a CH host and their k0smotron hosted control plane pods do
  too. Those pods need root, so `infrastructure/banlieue/kustomization.yaml` patches the namespace
  to Pod Security `enforce: privileged` (warn/audit stay `restricted`). Revert when banlieue allows
  External Providers in other namespaces (issue draft in notes/).
- Pod Security: every namespace labelled; levels chosen with `kubectl label --dry-run=server`
  (lists the pods a level would reject). One object, one owner: label a namespace only through
  whatever already applies it (vendored kustomization patch, FluxInstance patch for flux-system);
  k0s-autopilot (owned by k0s) stays unlabelled by decision. Exceptions live in
  tools/invariants/src/expected.rs with reasons.
- CAPI workers take the operator's SSH keys (break-glass, user `ubuntu`): when konnectivity is
  down, logs/exec through the API server are too. ssh ubuntu@<node IP> from the host.
- Don't compile on the hypervisor host: it starves the mgmt VM (controllers lose leader leases,
  crashloop). It recovers once the load is gone; tools/invariants shows when.
- A CAPI `Cluster` on CH hosts has no `infrastructureRef`, so k0smotron never fills
  `Cluster.spec.controlPlaneEndpoint`: declare it (mgmt-01:NodePort, matching the
  K0smotronControlPlane's `externalAddress`/`apiPort`) or workers never get join data.
- CAPI machines (`CloudHypervisorMachineTemplate`) name the host's own class names
  (`storageClass: default`, `networkClass: default`), not the Provider's abstract
  `standard`/`lab` that VMClasses use. banlieue (ADR-0129) copies each Machine's
  bootstrap Secret into the machine's userData; the template carries none.

## Virtualization (banlieue + Cloud Hypervisor)

- banlieue **v0.7.6** (VFIO passthrough, ADR-0136, released in v0.7.4), pinned in three places
  kept in step: `hack/vendor.sh` (in-cluster), `prepare-host.sh` (host binary, recognised by its
  checksum), `bootstrap-mgmt.sh` (bootstrap script). Running a main build is still supported
  (`hack/vendor.sh` comments, `hack/banlieue-host-binary.sh`) when a fix isn't released yet.
- `prepare-host.sh` runs `banlieue host cloud-hypervisor install`: Cloud Hypervisor VMM (v55) +
  CLOUDHV.fd firmware under `/opt/banlieue`, guest template units, the GPU as host device class
  `gpu`, and the host provider (disabled until it gets a cluster credential).
- The **management cluster's node** is not a banlieue object: it's built by banlieue's
  `scripts/bootstrap-k0s-cluster.sh` as plain systemd units (ADR-0099), because banlieue needs
  the cluster to exist first. Use `CH_TPM=false` (vTPM fix not released upstream).
- Everything after that is declarative: banlieue `VirtualMachine`/`VirtualMachinePool`, and
  Cluster API with banlieue as infrastructure provider and k0smotron as hosted control plane.
- banlieue is `v1alpha1` and moves fast. Pin it and read its ADRs (`docs/adr/`) before relying
  on behaviour. Upstream gaps and issues (GPU passthrough #190, CAPI bootstrap data #191, ...)
  are tracked in the gitignored `notes/banlieue-upstream.md`, not in the docs: they're not part
  of the architecture story.

## Network

- `br-lab` (systemd-networkd, files in `/etc/systemd/network/`): host `10.42.0.1/24`, DHCP
  `.100–.199`, NAT out of the default route (`eno2`, else `wlo1`), DNS from the host's resolved on `10.42.0.1`.
- k0s nodes get fixed MACs and static addresses below `.100`. - The host is a Tailscale subnet router for `10.42.0.0/24` (the router can't hold static routes),
  with `--accept-dns=false`: MagicDNS as the host's DNS made resolution flaky for host and VMs.
- The management node `mgmt-01` is `10.42.0.11` (static DHCP lease by MAC, set by bootstrap-mgmt.sh).
- VMs stay on the routed `br-lab`, not the home LAN: a Wi-Fi interface can't be bridged (the
  fallback uplink), and one subnet per host is the architecture anyway.

## k0s specifics (easy to get wrong)

- Kubernetes: **latest minor everywhere** (1.37, `K0S_VERSION` in `bootstrap/cluster/mgmt.env`, kubectl
  pin in `prepare-host.sh`). Running clusters upgrade one minor at a time:
  `bootstrap-mgmt.sh upgrade` walks `K0S_UPGRADE_PATH`. Check add-on support matrices first
  (cert-manager v1.21 officially stops at 1.36). mgmt has run 1.37.2 since 2026-11-15, so
  banlieue's MutatingAdmissionPolicies are vendored unfiltered.
- k0s runs **inside the VMs**, never on the host.
- k0s ships its **own containerd**: socket `/run/k0s/containerd.sock`, and it imports drop-in
  config from `/etc/k0s/containerd.d/*.toml`. Tools that assume `/etc/containerd/config.toml`
  or `/run/containerd/containerd.sock` will silently do the wrong thing. Its containerd is 2.x:
  drop-ins must be config version 3, or k0s fails its pre-flight at the next start.
- Data lives under `/var/lib/k0s`. Verify paths against the current k0s docs before relying on them.

## GPU setup

- **Whole-GPU passthrough with VFIO.** All four functions of the 2070 (`10de:1f02`, `10de:10f9`,
  `10de:1ada`, `10de:1adb`; IOMMU group 1, alone with the x16 root port) are bound to `vfio-pci`
  at boot by `prepare-host.sh`. Only `01:00.0` goes to the GPU VM.
- **No NVIDIA driver on the host.** The driver (R580 LTSB, `server`, the **proprietary**
  kernel module, apt-held) is installed inside the GPU VM (pool-gpu.yaml: DKMS for the running
  kernel; `bootstrap/node/prepare-gpu-node.sh` for hand-built VMs). Not `server-open`: on the
  2070 in a Cloud Hypervisor guest the open module runs nvidia-smi but fails every CUDA context.
- VFIO pins all of a GPU VM's RAM: no overcommit, and the VMM needs `LimitMEMLOCK=infinity`
  and access to `/dev/vfio/*`.
- Verify passthrough with `bootstrap/host/gpu-smoke-vm.sh` (`nvidia-smi` in a throwaway VM)
  before building nodes on it.
- GPU Operator runs with `driver.enabled=false` and its toolkit in **NRI mode**
  (`cdi.nriPluginEnabled: true`): GPUs reach containers as CDI devices through containerd's NRI
  plugin, and the toolkit writes **no containerd config**. No `nvidia` RuntimeClass: a pod asks
  for `nvidia.com/gpu` and that's all. (Pointing the toolkit at a k0s drop-in wrote a version-2
  config that broke k0s at the next reboot.)
- No vGPU, MIG or SR-IOV on this card. Share the GPU inside Kubernetes with GPU Operator
  **time-slicing** (then MPS, DRA).
- Verify the GPU end to end with real CUDA, not `nvidia-smi`: today the model check
  (`cluster-addons/inference-model`: completion, 100% on the GPU); a standalone CUDA Job needs
  time-slicing first (the GPU is exclusive and Ollama holds it).

## Inference constraints (RTX 2070)

- 8 GB VRAM: stick to small models (roughly 7–8B quantized: GGUF/AWQ/GPTQ, or smaller in fp16).
- Turing has no bf16, so use fp16 or quantized weights. Some newer kernels (e.g. FlashAttention 2) won't run.
- Start with Ollama or llama.cpp; try vLLM with small models once the basics work.
- Multi-GB CUDA images and model weights still take minutes to pull (and the model is pulled again
  whenever the gpu node is replaced). Cache, don't re-pull.

## Roadmap (rough order; status and exit checks in docs: reference/roadmap)

1. ~~Hypervisor host + GPU passthrough proven with the smoke VM~~ (done 2026-11-14)
2. ~~Management cluster (one CH VM) + Flux via **Flux Operator**; banlieue, Cluster API,
   k0smotron as add-ons; a test VirtualMachine through banlieue~~ (done 2026-11-14)
3. ~~Upgrade mgmt to Kubernetes 1.37, drop the MAP filter~~ (done 2026-11-15). ~~Then
   workload cluster `ai-01` (`workload-clusters/ai-01/`; **done 2026-12-04**, CUDA passing): k0smotron-hosted control plane (k0s 1.37), node pools
   `cpu` and `gpu` (the 2070 via banlieue VFIO device class `gpu`; smoke VM retired 2026-12-04 for
   its memory), each with a MachineHealthCheck; GPU Operator applied into ai-01 (`addons.yaml`),
   CUDA test pod passing~~. Substrate's feature gates go on the control plane in phase 7.
   One combined cluster on this host; the architecture supports many (e.g. inference split
   from agent clusters). mgmt stays tiny.
4. Node image pipeline: driver baked in, signed, SBOM, CVE gate, rolling image upgrades
5. DCGM exporter + Prometheus/Grafana; health and remediation (NVSentinel vs. my own controller
   in Rust or Go), MachineHealthCheck, fault injection
6. Scheduling: time-slicing vs MPS, Kueue, KAI Scheduler, DRA; Slurm on Kubernetes (Slinky)
7. Workloads: inference server on GPU pools (**running**: Ollama, qwen3.5:9b); Agent Substrate
   (CNCF, gVisor mode; no KVM in our VMs, no GPUs for actors yet) on CPU pools (**running** v1.0.1,
   suspend/resume proven 2026-12-11); agents reach inference through Substrate's egress
   gateway (same cluster, or across clusters)
8. bindy for lab DNS once there are LoadBalancer Services / Gateway routes to name

## How I like to work

- I'm a platform engineer (Kubernetes, Flux, Flux Operator contributor). Skip basics; explain
  GPU/inference/virtualization-specific concepts when they come up. That's the part I'm learning.
- Prefer Rust or Go for any custom tooling; bash is fine for bootstrap glue.
- Keep changes small and explain *why*, so the docs site can capture it.
- Docs diagrams: interactive React Flow components (`docs/src/components/flow/`); each diagram is
  a data file in `diagrams/` (layers, nodes with real project logos from `src/assets/logos/`,
  edges). Check new diagrams in a browser (light and dark) before calling them done.
