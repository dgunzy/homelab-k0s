//! Does the platform work, not merely run.
//!
//! The idea (and the habit of writing each check against a failure that
//! really happened) is Invariant Platform's `substrate verify`; the checks are
//! this architecture's: banlieue hosts, Cluster API machines that must turn
//! into nodes, hosted control planes reached through konnectivity. Pure
//! functions over `kubectl -o json` output; `main.rs` does the I/O.

use crate::expected::MACHINE_JOIN_DEADLINE_SECS;
use crate::json::{condition_status, i64_at, items, name, namespace, parse_rfc3339, str_at};
use crate::report::Report;
use serde_json::Value;

/// Every node is Ready. Zero nodes is a failure, not a vacuous pass.
pub fn nodes_ready(nodes: &Value, r: &mut Report) {
    let all = items(nodes);
    let not_ready: Vec<&str> = all
        .iter()
        .filter(|n| condition_status(n, "Ready") != "True")
        .map(name)
        .collect();
    if all.is_empty() {
        r.fail("no nodes");
    } else if not_ready.is_empty() {
        r.hold(format!("nodes: {} Ready", all.len()));
    } else {
        r.fail(format!("nodes not Ready: {}", not_ready.join(", ")));
    }
}

/// Every pod is healthy per container (a Running pod with one container in
/// CrashLoopBackOff is not healthy), and every DaemonSet is fully scheduled
/// and ready (a half-rolled DaemonSet still has Running pods).
pub fn pods_healthy(pods: &Value, daemonsets: &Value, r: &mut Report) {
    let mut bad = vec![];
    let mut counted = 0;
    for p in items(pods) {
        let phase = str_at(p, "/status/phase");
        if phase == "Succeeded" {
            continue;
        }
        counted += 1;
        let id = format!("{}/{}", namespace(p), name(p));
        let statuses = p
            .pointer("/status/containerStatuses")
            .and_then(Value::as_array)
            .map_or(&[][..], |v| v);
        let waiting: Vec<&str> = statuses
            .iter()
            .filter(|c| c.get("ready").and_then(Value::as_bool) != Some(true))
            .map(|c| {
                let reason = str_at(c, "/state/waiting/reason");
                if reason.is_empty() {
                    "not ready"
                } else {
                    reason
                }
            })
            .collect();
        if phase != "Running" {
            bad.push(format!("{id} ({phase})"));
        } else if !waiting.is_empty() {
            bad.push(format!("{id} ({})", waiting.join(", ")));
        }
    }
    for d in items(daemonsets) {
        let want = i64_at(d, "/status/desiredNumberScheduled").unwrap_or(0);
        let ready = i64_at(d, "/status/numberReady").unwrap_or(0);
        if ready < want {
            bad.push(format!(
                "daemonset {}/{} ({ready}/{want} ready)",
                namespace(d),
                name(d)
            ));
        }
    }
    if bad.is_empty() {
        r.hold(format!("pods: {counted} healthy, DaemonSets fully ready"));
    } else {
        bad.sort();
        r.fail(format!("unhealthy: {}", bad.join(", ")));
    }
}

/// Every hypervisor host's banlieue Provider is Ready and its heartbeat is
/// Alive. (A host whose credential expired kept a Ready=True Provider while
/// its process crashlooped on 401.)
pub fn providers(providers: &Value, r: &mut Report) {
    let all = items(providers);
    let mut bad = vec![];
    for p in all {
        let ready = condition_status(p, "Ready");
        let beat = str_at(p, "/status/workload/heartbeat");
        if ready != "True" || (!beat.is_empty() && beat != "Alive") {
            bad.push(format!("{} (Ready={ready}, heartbeat={beat})", name(p)));
        }
    }
    if all.is_empty() {
        r.info("hosts: no banlieue Providers declared");
    } else if bad.is_empty() {
        r.hold(format!("hosts: {} providers Ready and alive", all.len()));
    } else {
        r.fail(format!("hosts not serving: {}", bad.join(", ")));
    }
}

/// Every Cluster API Machine of `cluster` became a Node within the deadline.
/// WHY: a worker VM booted, got its join data, and never joined; the
/// MachineHealthCheck didn't replace it, and nothing said so for 23 hours.
pub fn machines_joined(machines: &Value, cluster: &str, now: i64, r: &mut Report) {
    let mine: Vec<&Value> = items(machines)
        .iter()
        .filter(|m| str_at(m, "/metadata/labels/cluster.x-k8s.io~1cluster-name") == cluster)
        .collect();
    let mut late = vec![];
    let mut joining = vec![];
    for m in &mine {
        if !str_at(m, "/status/nodeRef/name").is_empty() {
            continue;
        }
        let age = parse_rfc3339(str_at(m, "/metadata/creationTimestamp")).map(|t| now - t);
        let phase = str_at(m, "/status/phase");
        match age {
            Some(a) if a < MACHINE_JOIN_DEADLINE_SECS => {
                joining.push(format!("{} ({}m)", name(m), a / 60))
            }
            Some(a) => late.push(format!("{} ({phase}, no node after {}m)", name(m), a / 60)),
            None => late.push(format!("{} ({phase}, no node, age unknown)", name(m))),
        }
    }
    if !late.is_empty() {
        r.fail(format!("machines that never joined: {}", late.join(", ")));
    } else if mine.is_empty() {
        r.info("machines: none");
    } else {
        r.hold(format!(
            "machines: {} joined as nodes",
            mine.len() - joining.len()
        ));
    }
    if !joining.is_empty() {
        r.info(format!("machines still joining: {}", joining.join(", ")));
    }
}

/// The workload cluster has the nodes its MachineDeployments declare, Ready,
/// counted from the workload cluster itself, not from CAPI's status.
pub fn pools_have_nodes(deployments: &Value, cluster: &str, nodes: &Value, r: &mut Report) {
    let declared: i64 = items(deployments)
        .iter()
        .filter(|d| str_at(d, "/spec/clusterName") == cluster)
        .map(|d| i64_at(d, "/spec/replicas").unwrap_or(1))
        .sum();
    let ready = items(nodes)
        .iter()
        .filter(|n| condition_status(n, "Ready") == "True")
        .count() as i64;
    if ready >= declared {
        r.hold(format!("node pools: {ready} Ready of {declared} declared"));
    } else {
        r.fail(format!("node pools: {ready} Ready of {declared} declared"));
    }
}

/// The API server reaches each node's kubelet: `/api/v1/nodes/<n>/proxy/healthz`.
/// On a hosted control plane that path goes through konnectivity, which a
/// Ready node does not prove (`kubectl logs` and `exec` hang without it).
pub fn tunnel(results: &[(String, Result<String, String>)], r: &mut Report) {
    if results.is_empty() {
        r.info("api-server -> kubelet: no nodes to reach");
        return;
    }
    let bad: Vec<String> = results
        .iter()
        .filter_map(|(n, res)| match res {
            Ok(body) if body.trim() == "ok" => None,
            Ok(body) => Some(format!("{n} ({})", body.trim())),
            Err(e) => Some(format!("{n} ({e})")),
        })
        .collect();
    if bad.is_empty() {
        r.hold(format!(
            "api-server -> kubelet: {} nodes reached",
            results.len()
        ));
    } else {
        r.fail(format!(
            "api-server can't reach kubelets: {}",
            bad.join(", ")
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn list(v: Vec<Value>) -> Value {
        json!({ "items": v })
    }
    fn node(name: &str, ready: &str) -> Value {
        json!({"metadata": {"name": name}, "status": {"conditions": [{"type": "Ready", "status": ready}]}})
    }

    #[test]
    fn zero_nodes_is_not_a_pass() {
        let mut r = Report::default();
        nodes_ready(&list(vec![]), &mut r);
        assert_eq!(r.failed, vec!["no nodes"]);
    }

    #[test]
    fn running_pod_with_crashlooping_container_fails() {
        let pod = json!({"metadata": {"name": "p", "namespace": "kube-system"},
            "status": {"phase": "Running", "containerStatuses": [
                {"ready": true},
                {"ready": false, "state": {"waiting": {"reason": "CrashLoopBackOff"}}}]}});
        let mut r = Report::default();
        pods_healthy(&list(vec![pod]), &list(vec![]), &mut r);
        assert_eq!(
            r.failed,
            vec!["unhealthy: kube-system/p (CrashLoopBackOff)"]
        );
    }

    #[test]
    fn half_rolled_daemonset_fails() {
        let ds = json!({"metadata": {"name": "kube-router", "namespace": "kube-system"},
            "status": {"desiredNumberScheduled": 2, "numberReady": 1}});
        let mut r = Report::default();
        pods_healthy(&list(vec![]), &list(vec![ds]), &mut r);
        assert!(r.failed[0].contains("1/2 ready"));
    }

    #[test]
    fn provider_stale_heartbeat_fails_even_if_ready() {
        let p = json!({"metadata": {"name": "k0s-gpu-01"}, "status": {
            "conditions": [{"type": "Ready", "status": "True"}], "workload": {"heartbeat": "Stale"}}});
        let mut r = Report::default();
        providers(&list(vec![p]), &mut r);
        assert!(r.failed[0].contains("heartbeat=Stale"));
    }

    fn machine(name: &str, created: &str, node: Option<&str>) -> Value {
        json!({"metadata": {"name": name, "creationTimestamp": created,
                            "labels": {"cluster.x-k8s.io/cluster-name": "ai-01"}},
               "status": {"phase": "Provisioned", "nodeRef": node.map(|n| json!({"name": n}))}})
    }

    #[test]
    fn the_worker_that_never_joined() {
        // The real case: created 2026-11-15 ~20:50, still no node 23 h later.
        let now = parse_rfc3339("2026-11-16T23:50:00Z").unwrap();
        let mut r = Report::default();
        machines_joined(
            &list(vec![machine(
                "ai-01-cpu-bhgcs",
                "2026-11-16T00:50:00Z",
                None,
            )]),
            "ai-01",
            now,
            &mut r,
        );
        assert!(r.failed[0].contains("no node after 1380m"), "{r:?}");
    }

    #[test]
    fn a_new_machine_is_joining_not_failing() {
        let now = parse_rfc3339("2026-11-17T00:40:00Z").unwrap();
        let ms = list(vec![
            machine("a", "2026-11-17T00:32:23Z", None),
            machine("b", "2026-11-16T00:00:00Z", Some("b")),
            {
                let mut m = machine("other-cluster", "2026-01-01T00:00:00Z", None);
                m["metadata"]["labels"]["cluster.x-k8s.io/cluster-name"] = json!("ai-02");
                m
            },
        ]);
        let mut r = Report::default();
        machines_joined(&ms, "ai-01", now, &mut r);
        assert!(r.failed.is_empty(), "{r:?}");
        assert_eq!(r.info, vec!["machines still joining: a (7m)"]);
    }

    #[test]
    fn pools_count_ready_nodes_in_the_workload_cluster() {
        let md = list(vec![
            json!({"spec": {"clusterName": "ai-01", "replicas": 2}}),
        ]);
        let mut r = Report::default();
        pools_have_nodes(
            &md,
            "ai-01",
            &list(vec![node("a", "True"), node("b", "False")]),
            &mut r,
        );
        assert_eq!(r.failed, vec!["node pools: 1 Ready of 2 declared"]);
    }

    #[test]
    fn tunnel_failure_names_the_node() {
        let mut r = Report::default();
        tunnel(
            &[
                ("a".into(), Ok("ok".into())),
                ("b".into(), Err("timeout".into())),
            ],
            &mut r,
        );
        assert_eq!(
            r.failed,
            vec!["api-server can't reach kubelets: b (timeout)"]
        );
    }
}
