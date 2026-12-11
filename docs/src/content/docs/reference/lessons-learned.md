---
title: Lessons learned
description: Things that broke while building this, and what fixed them.
---

Collected while building the reference deployment. Most are general; each fix is now in the
scripts or manifests.

## Hosts and networking

| What happened | Why | Fix |
|---|---|---|
| VMs can't share the LAN when the host is on Wi-Fi | A Wi-Fi client can't be a bridge port; the access point drops frames from MACs that never associated | A routed bridge per host with DHCP, DNS and NAT; a subnet route to reach it |
| Name resolution intermittently failed on the host and in every VM | Tailscale's MagicDNS became the host's default DNS route | `--accept-dns=false` on subnet-router hosts |
| `scp` failed with "subsystem request failed" | `sshd_config` had been written before openssh was installed, so the package's defaults (sftp subsystem, `Include`, PAM) never landed | Restore the packaged default; keep policy in a drop-in |
| Kubernetes nodes can't change address | k0s doesn't survive it | Fixed MACs and static DHCP leases for node VMs |

## GPU passthrough

| What happened | Why | Fix |
|---|---|---|
| The VM tooling's install failed at its TPM step on Ubuntu | AppArmor confines `swtpm` to libvirt's paths | A local AppArmor rule, via the hook the packaged profile includes |
| Installing the guest driver upgraded the guest kernel | The prebuilt module package follows the newest kernel | Pin kernel and driver together in node images |
| A guest can't take the GPU if one function of the card is left on a host driver | Everything in an IOMMU group goes to one owner | Bind every function to `vfio-pci`, ordered ahead of the drivers that would claim them |
| The first GPU worker joined the cluster without a working driver | `ubuntu-drivers` installed the prebuilt module for the newest kernel in the archive, not the image's; the module for the image's kernel needed a driver version the archive no longer has. The bootstrap runs as one script without `set -e`, so `nvidia-smi` failing didn't stop k0s | Build the module for the running kernel (DKMS) and `exit 1` before k0s unless `nvidia-smi` lists the GPU; bake kernel and driver as a pair in node images (phase 4) |
| `nvidia-smi` said "No devices were found" right after `modprobe nvidia` | The device nodes weren't there yet | Retry for a few seconds before deciding |
| `nvidia-smi` worked, but every CUDA program failed with `initialization error`, in containers and on the node itself | NVIDIA's open kernel module, recommended for Turing and newer, doesn't run CUDA on this GeForce Turing card in a Cloud Hypervisor guest. The proprietary module of the same release does, with GSP firmware on or off. Every earlier check had stopped at `nvidia-smi` | Use the proprietary module (`nvidia-dkms-580-server`); the exit check runs real CUDA (vectorAdd), not `nvidia-smi` |

## Kubernetes and GitOps

| What happened | Why | Fix |
|---|---|---|
| `kubectl get provider <name>` returned NotFound for an object that existed | Cluster API also defines a `Provider` kind | Use `providers.banlieue.io` |
| A VM never scheduled | banlieue schedules VMs only onto Providers in the VM's own namespace | Put VMs for host providers in `banlieue-system` |
| Workers never got join data (`Control plane is not ready yet`) although the hosted control plane was up | k0smotron publishes its endpoint only through an infrastructure cluster object, and a Cloud Hypervisor cluster has none, so `Cluster.spec.controlPlaneEndpoint` stayed empty | Declare the endpoint on the `Cluster` (the management node's NodePort), matching the control plane's `externalAddress` and `apiPort` |
| Nothing pushed to git reached the cluster for three days, with every Kustomization Ready | An experiment had suspended the root Kustomization (and two more) by hand, and the checker reported suspension as information | invariants fails on a Kustomization suspended by anything other than Flux applying git (from `managedFields`) |
| A worker went NotReady (`container runtime is down`) during a compile on the host, and stayed that way | The host ran out of memory; the guest's containerd didn't come back, and the health check didn't replace the machine | Restarted the guest's VMM unit (the provider recreated the VM from its spec, same disk). An in-place `ch-remote reboot` failed: the vsock socket was still bound |
| After the host's first reboot with the GPU pool, the GPU node never came back: k0s refused to start | The GPU Operator's toolkit, pointed at a k0s containerd drop-in, had written a containerd config **version 2**; k0s's containerd 2 took it live but its pre-flight rejects it at start, and the toolkit that could rewrite it is a pod | Toolkit in NRI mode (`cdi.nriPluginEnabled`): GPUs injected as CDI devices, no containerd config written. Reboot-test anything that writes node config |
| Management controllers restarted hundreds of times over weeks (Cluster API 166, k0smotron 120, Flux about 60), and Flux sometimes couldn't apply a cluster because Cluster API's webhook was down | Each loses its leader lease when a renewal takes longer than its 10 s deadline, which the management node's API did whenever guests on the same disk downloaded or compiled | 60 s leases with a 40 s renew deadline for Cluster API, cert-manager and Flux; k0smotron (fixed timing) runs without leader election, one replica, `maxSurge: 0`. Guest IO still competes with the management node's |
| A Cluster API worker never settled: konnectivity crashlooped, then `exec format error` in kube-router | The guests' memory slice was still sized for one smoke VM (2 GiB); the 3 GiB worker's VMM was OOM-killed inside it every few minutes, once mid image pull (a corrupt layer). Cluster API machines name their host and skip banlieue's capacity check, so nothing refused it | Size `GUEST_MEMORY_MAX` for every guest, workers included; replace the damaged machine; invariants now fails on any OOM kill in banlieue's slices |
| The management VM wouldn't start after the host lost power mid-shutdown (`InvalidClusterIndex`, then `Address in use`) | The qcow2 disk was left marked dirty, and Cloud Hypervisor refuses it; the failed start left `serial.sock` behind for every retry. The data was fine (`qemu-img check`) | Run `qemu-img check -r leaks` and remove stale sockets before every start (a systemd drop-in) |
| The host provider crashlooped with 401 after a day off | Its token lives 24 h and is only renewed while it runs | A boot-time unit re-issues it when it has expired |
| A hosted control plane's pods were rejected | banlieue enforces Pod Security `restricted` on its namespace, where Cloud Hypervisor hosts' Providers (and so CAPI clusters on them) must live; k0s controller pods run as root | Enforce `privileged` on that namespace, keep `restricted` warn/audit; raise it upstream |
| An admission policy manifest failed to apply | `MutatingAdmissionPolicy` is only served from Kubernetes 1.36 | Filtered it out at vendor time until the management cluster was upgraded to 1.37, then dropped the filter |
| Flux would have erased literal `${...}` templates in a manifest | `postBuild` substitution applies to every string | Enable substitution only where a manifest is a clusterctl template |
| Interactive diagrams vanished on hover | React Flow hides nodes until measured; rebuilding node objects loses the measurements | Build nodes once; highlight with CSS |

## Agent Substrate

| What happened | Why | Fix |
|---|---|---|
| Every Substrate pod waited on its volumes ("matched zero ClusterTrustBundles", "credential bundle is not issued yet") | The pod certificate controller, which publishes the trust bundles and signs pod certificates, was rejected by its namespace's Pod Security level: no `seccompProfile` | Patch the runtime default in; the namespace stays `restricted` |
| `ate-idp-server` exited (`--issuer` required), `ate-api-server` exited (`--authz-bootstrap-owners` must list a principal), and `kubectl ate proxy` got EOF | The installer sets these when it renders the bundle; the manifests alone don't have them, and an empty router allowlist means its Envoy serves no listener | Kustomize patches for the issuer, a dedicated bootstrap owner, and the router allowlist |
| The installer's `create` steps would rotate every CA on a second run | They regenerate by design ("to redo one on a running cluster") | The bootstrap skips anything that exists |
| The API rejected a ServiceAccount token | Substrate's JWT provider wants audience `api.ate-system.svc` | `kubectl create token ... --audience api.ate-system.svc` |
| Replacing the gpu node left Ollama with no model | The model volume is the node's own disk, and the model Job had already completed | A sidecar pulls, checks and loads the pinned model whenever the Ollama pod starts |

## Installing the host OS

The example host's unattended install had its own set of lessons (an installer without Wi-Fi
support, offline package failures, a password hash broken by a stray carriage return). They're
on the [OS install helper](../../example/os-install/) page.
