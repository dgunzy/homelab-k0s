//! The platform's decisions, as data the checks assert against.
//!
//! Each exception carries its reason: a namespace below `restricted` or a
//! cluster-admin holder is fine only if someone decided it, and the decision
//! is reviewed here like code. Anything not listed is a finding. (The pattern
//! is Invariant Platform's EXPECTED_* lists.)

/// Which kind of cluster a scope is. Expectations differ: the management
/// cluster runs the platform, workload clusters run what it hands them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Management,
    Workload,
}

/// Namespaces allowed below Pod Security `restricted`: (namespace, the lowest
/// level allowed, why). Levels were chosen with `kubectl label --dry-run=server`,
/// which lists every running pod a level would reject.
pub fn below_restricted(role: Role) -> &'static [(&'static str, &'static str, &'static str)] {
    match role {
        Role::Management => &[
            (
                "kube-system",
                "privileged",
                "kube-proxy and kube-router use host namespaces",
            ),
            (
                "banlieue-system",
                "privileged",
                "CH hosts' Providers live only here, so do CAPI clusters on them and their k0smotron \
                 control planes, which run as root (infrastructure/banlieue/kustomization.yaml)",
            ),
        ],
        Role::Workload => &[
            (
                "kube-system",
                "privileged",
                "kube-proxy and kube-router use host namespaces",
            ),
            (
                "gpu-operator",
                "privileged",
                "container toolkit, device plugin and DCGM configure the runtime and the GPU",
            ),
            (
                "local-path-storage",
                "privileged",
                "the provisioner's helper pods create and delete volume directories on the node (hostPath)",
            ),
            (
                "ate-system",
                "privileged",
                "Agent Substrate's atelet runs as root with hostPath mounts and starts gVisor (runsc) workers",
            ),
            (
                "otel-system",
                "baseline",
                "Agent Substrate's bundled OpenTelemetry collector and Prometheus (Kind profile)",
            ),
            (
                "agents",
                "privileged",
                "Agent Substrate's gVisor workers: runsc sets up its sandbox inside the worker pod",
            ),
        ],
    }
}

/// Namespaces deliberately left without a Pod Security label: (namespace, why).
/// Reported as info, never counted as holding.
pub const UNLABELLED_BY_DECISION: &[(&str, &str)] = &[(
    "k0s-autopilot",
    "owned by k0s's own manifest applier; a second owner adding labels is how Invariant \
     Platform's ADR-191 outage started (one object, one owner), and it runs no pods",
)];

/// Namespaces exempt from default-deny NetworkPolicy, with the reason.
pub fn netpol_exempt(role: Role) -> &'static [(&'static str, &'static str)] {
    match role {
        Role::Management => &[(
            "flux-system",
            "Flux's own policy allows all egress: registries are reached by name, not address",
        )],
        Role::Workload => &[],
    }
}

/// Subjects allowed to hold cluster-admin.
pub fn cluster_admin(role: Role) -> &'static [&'static str] {
    match role {
        Role::Management => &[
            "Group/system:masters",
            "ServiceAccount/kustomize-controller",
            "ServiceAccount/flux-operator",
        ],
        Role::Workload => &["Group/system:masters"],
    }
}

/// A Machine with no Node after this long has failed to join. First boot
/// downloads k0s over the example host's Wi-Fi (about 4 minutes measured), so
/// this is generous; the MachineHealthCheck's nodeStartupTimeout is 20 min.
pub const MACHINE_JOIN_DEADLINE_SECS: i64 = 30 * 60;

/// The provider's token is renewed at half its 24 h life while it runs; less
/// than this left means it isn't being renewed.
pub const PROVIDER_TOKEN_MIN_TTL_SECS: i64 = 2 * 3600;

/// Host units that must be running (or, for oneshots, enabled) on a
/// hypervisor host that runs the management node. `{node}` is the node name.
pub const HOST_ACTIVE_UNITS: &[&str] = &[
    "banlieue-provider-cloud-hypervisor.service",
    "k0s-vm-{node}.service",
];
pub const HOST_ENABLED_UNITS: &[&str] = &["homelab-heal.service"];
