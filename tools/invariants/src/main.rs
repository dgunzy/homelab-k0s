//! `invariants`: check the management cluster, every workload cluster Cluster
//! API knows about, and (with `--host`) the hypervisor host it runs on.
//!
//! All I/O lives here: `kubectl` for clusters (the same credential resolution
//! the operator uses by hand), sysfs and `systemctl` for the host. Exit status
//! is 0 when every asserted invariant holds, 1 when any doesn't, 2 when the
//! run itself couldn't start.

use anyhow::{Context, Result, bail};
use base64::Engine;
use clap::Parser;
use invariants::expected::{self, Role};
use invariants::json::{items, name, namespace, str_at};
use invariants::report::{Report, Run};
use invariants::{host, posture, verify};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Parser)]
#[command(
    version,
    about = "Assert that the platform works, not merely that it runs"
)]
struct Args {
    /// Management cluster kubeconfig (default: $KUBECONFIG, else ~/.kube/homelab-mgmt.kubeconfig).
    #[arg(long)]
    kubeconfig: Option<PathBuf>,
    /// Also check this machine as a hypervisor host.
    #[arg(long)]
    host: bool,
    /// The host's config (bootstrap/host/hosts/<host>.env), for its GPU.
    #[arg(long)]
    host_config: Option<PathBuf>,
    /// The management node VM whose unit must be running on this host.
    #[arg(long, default_value = "mgmt-01")]
    mgmt_node: String,
    /// Only `verify` (does it work) or `posture` (security controls).
    #[arg(long, value_parser = ["verify", "posture"])]
    only: Option<String>,
    /// Print the run as JSON (for a timer to record).
    #[arg(long)]
    json: bool,
}

fn main() {
    let args = Args::parse();
    match run(&args) {
        Ok(run) => {
            if args.json {
                println!("{}", run.json());
            } else {
                print!("{}", run.text());
            }
            std::process::exit(if run.ok() { 0 } else { 1 });
        }
        Err(e) => {
            eprintln!("invariants: {e:#}");
            std::process::exit(2);
        }
    }
}

/// A `kubectl` against one cluster.
struct Kube {
    kubeconfig: PathBuf,
}

impl Kube {
    fn get(&self, args: &[&str]) -> Result<Value> {
        let out = Command::new("kubectl")
            .arg("--kubeconfig")
            .arg(&self.kubeconfig)
            .arg("--request-timeout=20s")
            .arg("get")
            .args(args)
            .args(["-o", "json"])
            .output()
            .context("running kubectl")?;
        if !out.status.success() {
            // kubectl repeats a connection error once per retry: keep the last line.
            let err = String::from_utf8_lossy(&out.stderr);
            bail!("{}", err.trim().lines().last().unwrap_or("kubectl failed"));
        }
        Ok(serde_json::from_slice(&out.stdout)?)
    }

    fn raw(&self, path: &str) -> Result<String, String> {
        let out = Command::new("kubectl")
            .arg("--kubeconfig")
            .arg(&self.kubeconfig)
            .args(["--request-timeout=10s", "get", "--raw", path])
            .output()
            .map_err(|e| e.to_string())?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            let err = String::from_utf8_lossy(&out.stderr);
            Err(err.lines().last().unwrap_or("failed").trim().to_owned())
        }
    }
}

/// Run `check` on a query's result, or record that the query failed: a check
/// that couldn't look is a failure, never a silent pass.
fn with(r: &mut Report, what: &str, q: Result<Value>, check: impl FnOnce(&Value, &mut Report)) {
    match q {
        Ok(v) => check(&v, r),
        Err(e) => r.fail(format!("could not check {what}: {e}")),
    }
}

fn run(args: &Args) -> Result<Run> {
    let kubeconfig = match (&args.kubeconfig, std::env::var_os("KUBECONFIG")) {
        (Some(p), _) => p.clone(),
        (None, Some(p)) => PathBuf::from(p),
        (None, None) => home().join(".kube/homelab-mgmt.kubeconfig"),
    };
    let mgmt = Kube { kubeconfig };
    let do_verify = args.only.as_deref() != Some("posture");
    let do_posture = args.only.as_deref() != Some("verify");
    let mut out = Run::default();

    // Management cluster.
    let mut r = Report::default();
    cluster_checks(&mgmt, Role::Management, do_verify, do_posture, &mut r);
    if do_verify {
        with(
            &mut r,
            "providers",
            mgmt.get(&["providers.banlieue.io", "-A"]),
            verify::providers,
        );
    }
    if do_posture {
        with(
            &mut r,
            "the config artifact",
            mgmt.get(&[
                "ocirepositories.source.toolkit.fluxcd.io",
                "-n",
                "flux-system",
                "flux-system",
            ]),
            posture::source_verified,
        );
    }
    out.scopes.push(("management cluster".into(), r));

    // Workload clusters: every Cluster API Cluster.
    let clusters = mgmt
        .get(&["clusters.cluster.x-k8s.io", "-A"])
        .context("listing Cluster API clusters")?;
    let machines = mgmt.get(&["machines.cluster.x-k8s.io", "-A"]);
    let deployments = mgmt.get(&["machinedeployments.cluster.x-k8s.io", "-A"]);
    for c in items(&clusters) {
        let (ns, cname) = (namespace(c), name(c));
        let mut r = Report::default();
        if do_verify {
            let now = unix_now();
            with(&mut r, "machines", clone(&machines), |m, r| {
                verify::machines_joined(m, cname, now, r)
            });
        }
        match workload_kubeconfig(&mgmt, ns, cname) {
            Ok(kc) => {
                let wk = Kube {
                    kubeconfig: kc.path.clone(),
                };
                cluster_checks(&wk, Role::Workload, do_verify, do_posture, &mut r);
                if do_verify {
                    let nodes = wk.get(&["nodes"]);
                    if let (Ok(md), Ok(n)) = (&deployments, &nodes) {
                        verify::pools_have_nodes(md, cname, n, &mut r);
                    }
                    if let Ok(n) = &nodes {
                        let probes: Vec<(String, Result<String, String>)> = items(n)
                            .iter()
                            .map(|node| {
                                let nn = name(node).to_owned();
                                let res = wk.raw(&format!("/api/v1/nodes/{nn}/proxy/healthz"));
                                (nn, res)
                            })
                            .collect();
                        verify::tunnel(&probes, &mut r);
                    }
                }
            }
            Err(e) => r.fail(format!("can't reach the cluster: {e:#}")),
        }
        out.scopes
            .push((format!("workload cluster {ns}/{cname}"), r));
    }

    if args.host {
        out.scopes.push(("host".into(), host_checks(args)));
    }
    Ok(out)
}

/// The checks every cluster gets, management or workload.
fn cluster_checks(k: &Kube, role: Role, do_verify: bool, do_posture: bool, r: &mut Report) {
    if do_verify {
        with(r, "nodes", k.get(&["nodes"]), verify::nodes_ready);
        match (k.get(&["pods", "-A"]), k.get(&["daemonsets", "-A"])) {
            (Ok(p), Ok(d)) => verify::pods_healthy(&p, &d, r),
            (Err(e), _) | (_, Err(e)) => r.fail(format!("could not check pods: {e}")),
        }
        if role == Role::Management {
            with(
                r,
                "Flux",
                k.get(&[
                    "kustomizations.kustomize.toolkit.fluxcd.io",
                    "-A",
                    "--show-managed-fields",
                ]),
                posture::flux,
            );
        }
    }
    if do_posture {
        let ns = k.get(&["namespaces"]);
        with(r, "pod security", clone(&ns), |n, r| {
            posture::pod_security(n, role, r)
        });
        match (&ns, k.get(&["networkpolicies", "-A"])) {
            (Ok(n), Ok(p)) => posture::default_deny(n, &p, role, r),
            (Err(e), _) => r.fail(format!("could not check network policy: {e}")),
            (_, Err(e)) => r.fail(format!("could not check network policy: {e}")),
        }
        with(
            r,
            "cluster-admin",
            k.get(&["clusterrolebindings"]),
            |b, r| posture::cluster_admin(b, role, r),
        );
    }
}

fn clone(v: &Result<Value>) -> Result<Value> {
    match v {
        Ok(v) => Ok(v.clone()),
        Err(e) => Err(anyhow::anyhow!("{e}")),
    }
}

/// A workload cluster's kubeconfig, from the Secret Cluster API keeps for it,
/// written 0600 to a temp file that's removed when dropped.
struct TempKubeconfig {
    path: PathBuf,
}

impl Drop for TempKubeconfig {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn workload_kubeconfig(mgmt: &Kube, ns: &str, cluster: &str) -> Result<TempKubeconfig> {
    let secret = mgmt.get(&["secret", "-n", ns, &format!("{cluster}-kubeconfig")])?;
    let data = base64::engine::general_purpose::STANDARD
        .decode(str_at(&secret, "/data/value"))
        .context("decoding the kubeconfig Secret")?;
    let path = std::env::temp_dir().join(format!(
        "invariants-{}-{cluster}.kubeconfig",
        std::process::id()
    ));
    write_private(&path, &data)?;
    Ok(TempKubeconfig { path })
}

#[cfg(unix)]
fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(data)?;
    Ok(())
}

fn host_checks(args: &Args) -> Report {
    let mut r = Report::default();

    let slot = args
        .host_config
        .as_deref()
        .and_then(|p| env_value(p, "GPU_PCI_SLOT"))
        .unwrap_or_default();
    host::gpu_on_vfio(&gpu_functions(&slot), &mut r);

    host::provider_token(provider_token_ttl(), &mut r);

    // A little longer than the timer's 30 min, so consecutive runs overlap.
    let window = "35min";
    let kernel: Vec<String> = Command::new("journalctl")
        .args([
            "-k",
            "--since",
            &format!("-{window}"),
            "--no-pager",
            "-o",
            "cat",
        ])
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    host::guest_oom_kills(&kernel, window, &mut r);

    let need_active: Vec<String> = expected::HOST_ACTIVE_UNITS
        .iter()
        .map(|u| u.replace("{node}", &args.mgmt_node))
        .collect();
    let need_enabled: Vec<String> = expected::HOST_ENABLED_UNITS
        .iter()
        .map(|u| u.to_string())
        .collect();
    let mut states = vec![];
    for u in need_active.iter().chain(&need_enabled) {
        let out = Command::new("systemctl")
            .args([
                "show",
                u,
                "-p",
                "ActiveState",
                "-p",
                "UnitFileState",
                "--value",
            ])
            .output();
        if let Ok(o) = out {
            let s = String::from_utf8_lossy(&o.stdout);
            let mut l = s.lines();
            let (a, e) = (l.next().unwrap_or(""), l.next().unwrap_or(""));
            states.push((u.clone(), a.to_owned(), e.to_owned()));
        }
    }
    let failed: Vec<String> = Command::new("systemctl")
        .args(["list-units", "--state=failed", "--plain", "--no-legend"])
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter_map(|l| l.split_whitespace().next().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    host::units(&states, &need_active, &need_enabled, &failed, &mut r);
    r
}

/// `KEY=value` (optionally quoted) from a host's .env file.
fn env_value(path: &Path, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().find_map(|l| {
        let v = l.trim().strip_prefix(key)?.strip_prefix('=')?;
        Some(v.split('#').next()?.trim().trim_matches('"').to_owned())
    })
}

/// Every PCI function in `slot` (e.g. 0000:01:00) and its bound driver.
fn gpu_functions(slot: &str) -> Vec<(String, String)> {
    if slot.is_empty() {
        return vec![];
    }
    let mut out: Vec<(String, String)> = std::fs::read_dir("/sys/bus/pci/devices")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let addr = e.file_name().to_string_lossy().into_owned();
            addr.starts_with(&format!("{slot}.")).then(|| {
                let driver = std::fs::read_link(e.path().join("driver"))
                    .ok()
                    .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                    .unwrap_or_default();
                (addr, driver)
            })
        })
        .collect();
    out.sort();
    out
}

/// Seconds the host provider's token has left (`exp` from the JWT), or None
/// when it can't be read.
fn provider_token_ttl() -> Option<i64> {
    let tok = std::fs::read_to_string("/etc/banlieue/credentials/token").ok()?;
    let payload = tok.trim().split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    let claims: Value = serde_json::from_slice(&bytes).ok()?;
    Some(claims.get("exp")?.as_i64()? - unix_now())
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map_or_else(|| PathBuf::from("/root"), PathBuf::from)
}
