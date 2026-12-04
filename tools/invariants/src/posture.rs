//! Security posture: the controls the platform claims, asserted from outside.
//!
//! Adapted from Invariant Platform's `posture.rs`
//! (github.com/InvariantPlatform/cluster, MIT), whose lesson this module
//! exists for: most defects are controls that were installed and quietly not
//! working (labels stripped while Flux said Ready, verification that would
//! accept anyone's signature). Every function is pure: it takes the JSON
//! `kubectl` returned and records findings, so fixtures exercise the states a
//! healthy cluster never reaches. Changes from the original: expectations are
//! per cluster role (`expected.rs`), and suspended Kustomizations are info.

use crate::expected::{self, Role};
use crate::json::{condition, items, name, namespace, str_at};
use crate::report::Report;
use serde_json::Value;

/// privileged < baseline < restricted; anything unknown ranks as privileged.
fn pss_rank(level: &str) -> u8 {
    match level {
        "restricted" => 2,
        "baseline" => 1,
        _ => 0,
    }
}

/// Every namespace enforces a Pod Security level, and every level below
/// `restricted` is one the platform decided on, no lower than decided.
pub fn pod_security(namespaces: &Value, role: Role, r: &mut Report) {
    pod_security_against(namespaces, expected::below_restricted(role), r);
}

/// `pod_security` with the decisions passed in, so fixtures don't depend on
/// this platform's namespaces.
pub fn pod_security_against(namespaces: &Value, expected: &[(&str, &str, &str)], r: &mut Report) {
    let level = |n: &Value| {
        n.pointer("/metadata/labels/pod-security.kubernetes.io~1enforce")
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let all = items(namespaces);
    let unlabelled_ok = |n: &str| {
        expected::UNLABELLED_BY_DECISION
            .iter()
            .any(|(e, _)| *e == n)
    };
    let mut decided: Vec<&str> = all
        .iter()
        .filter(|n| level(n).is_none())
        .map(name)
        .filter(|n| unlabelled_ok(n))
        .collect();
    if !decided.is_empty() {
        decided.sort_unstable();
        r.info(format!(
            "pod security: unlabelled by decision: {}",
            decided.join(", ")
        ));
    }
    let mut missing: Vec<&str> = all
        .iter()
        .filter(|n| level(n).is_none())
        .map(name)
        .filter(|n| !unlabelled_ok(n))
        .collect();
    if !missing.is_empty() {
        missing.sort_unstable();
        r.fail(format!(
            "namespaces with NO Pod Security enforcement: {}",
            missing.join(", ")
        ));
        return;
    }
    let mut below = 0;
    let mut unexpected = Vec::new();
    for n in all {
        // Unlabelled namespaces were judged above (missing, or decided).
        let Some(lvl) = level(n) else { continue };
        let ns = name(n);
        if pss_rank(&lvl) == 2 {
            continue;
        }
        below += 1;
        match expected.iter().find(|(e, _, _)| *e == ns) {
            None => unexpected.push(format!("{ns} ({lvl}, not a platform decision)")),
            Some((_, floor, _)) if pss_rank(&lvl) < pss_rank(floor) => {
                unexpected.push(format!("{ns} ({lvl}, decided no lower than {floor})"));
            }
            Some(_) => {}
        }
    }
    if unexpected.is_empty() {
        r.hold(format!(
            "pod security: {} namespaces enforced, {below} below restricted, all decided",
            all.len() - decided.len()
        ));
    } else {
        unexpected.sort();
        r.fail(format!(
            "pod security below restricted without a decision: {}",
            unexpected.join(", ")
        ));
    }
}

fn no_rules(p: &Value, field: &str) -> bool {
    p.pointer(field)
        .and_then(Value::as_array)
        .is_none_or(Vec::is_empty)
}

/// Every namespace denies ingress and egress by default. A policy counts only
/// with an empty podSelector, both policy types and no rules: `egress: [{}]`
/// on the same shape allows everything.
pub fn default_deny(namespaces: &Value, policies: &Value, role: Role, r: &mut Report) {
    let exempt = expected::netpol_exempt(role);
    let mut have: Vec<&str> = items(policies)
        .iter()
        .filter(|p| {
            let empty_selector = p
                .pointer("/spec/podSelector")
                .and_then(Value::as_object)
                .is_some_and(|m| m.is_empty());
            let types: Vec<&str> = p
                .pointer("/spec/policyTypes")
                .and_then(Value::as_array)
                .map_or(vec![], |a| a.iter().filter_map(Value::as_str).collect());
            empty_selector
                && types.contains(&"Ingress")
                && types.contains(&"Egress")
                && no_rules(p, "/spec/ingress")
                && no_rules(p, "/spec/egress")
        })
        .map(namespace)
        .collect();
    have.sort_unstable();
    have.dedup();
    let mut gaps: Vec<&str> = items(namespaces)
        .iter()
        .map(name)
        .filter(|n| !have.contains(n) && !exempt.iter().any(|(e, _)| e == n))
        .collect();
    if gaps.is_empty() {
        r.hold(format!(
            "network policy: {} namespaces default-deny",
            have.len()
        ));
    } else {
        gaps.sort_unstable();
        r.fail(format!(
            "namespaces with NO default-deny NetworkPolicy: {}",
            gaps.join(", ")
        ));
    }
}

/// cluster-admin has exactly the holders the platform decided on.
pub fn cluster_admin(bindings: &Value, role: Role, r: &mut Report) {
    let allowed = expected::cluster_admin(role);
    let mut subjects: Vec<String> = items(bindings)
        .iter()
        .filter(|b| str_at(b, "/roleRef/name") == "cluster-admin")
        .flat_map(|b| {
            b.get("subjects")
                .and_then(Value::as_array)
                .map_or(vec![], |a| {
                    a.iter()
                        .map(|s| format!("{}/{}", str_at(s, "/kind"), str_at(s, "/name")))
                        .collect()
                })
        })
        .collect();
    subjects.sort();
    subjects.dedup();
    let unexpected: Vec<&str> = subjects
        .iter()
        .map(String::as_str)
        .filter(|s| !allowed.contains(s))
        .collect();
    if unexpected.is_empty() {
        r.hold(format!(
            "cluster-admin: {} subjects, all decided",
            subjects.len()
        ));
    } else {
        r.fail(format!(
            "UNEXPECTED cluster-admin subjects: {}",
            unexpected.join(", ")
        ));
    }
}

/// Reasons that mean "working on it", not "broken". Treating them as broken
/// turns every deploy into an alert people learn to ignore.
const PROGRESSING: &[&str] = &[
    "Progressing",
    "ProgressingWithRetry",
    "DependencyNotReady",
    "ReconciliationSucceeded",
];

/// Every Flux Kustomization is Ready or legitimately mid-reconcile. A missing
/// Ready condition is not healthy: it's how one that never started looks fine.
/// Suspended ones are info when the suspension is in git, and a failure when
/// it was done by hand: a `flux suspend` or `kubectl patch` left behind after
/// an experiment stops everything below it from reaching the cluster, with
/// every Kustomization still Ready (three Kustomizations stayed suspended for
/// three days that way). Who set `spec.suspend` is in managedFields: Flux and
/// the Flux Operator apply git with server-side Apply, a hand edit is an Update.
/// One line whatever the state, so a rollout can't change the count.
pub fn flux(kustomizations: &Value, r: &mut Report) {
    let (mut active, mut bad, mut moving) = (0, vec![], vec![]);
    let (mut suspended, mut by_hand) = (vec![], vec![]);
    for k in items(kustomizations) {
        let id = format!("{}/{}", namespace(k), name(k));
        if k.pointer("/spec/suspend").and_then(Value::as_bool) == Some(true) {
            match suspended_by_hand(k) {
                Some(manager) => by_hand.push(format!("{id} (by {manager})")),
                None => suspended.push(id),
            }
            continue;
        }
        active += 1;
        match condition(k, "Ready") {
            None => bad.push(format!("{id} (no Ready condition)")),
            Some(c) if str_at(c, "/status") == "True" => {}
            Some(c) => {
                let reason = str_at(c, "/reason");
                if str_at(c, "/status") == "Unknown" || PROGRESSING.contains(&reason) {
                    moving.push(format!("{id} ({reason})"));
                } else {
                    bad.push(format!("{id} ({reason})"));
                }
            }
        }
    }
    if !by_hand.is_empty() {
        r.fail(format!(
            "Flux Kustomizations suspended outside git: {}",
            by_hand.join(", ")
        ));
    } else if !bad.is_empty() {
        r.fail(format!("Flux Kustomizations not Ready: {}", bad.join(", ")));
    } else if moving.is_empty() {
        r.hold(format!("flux: {active} kustomizations Ready"));
    } else {
        r.hold(format!(
            "flux: {active} kustomizations reconciling ({} mid-reconcile: {})",
            moving.len(),
            moving.join(", ")
        ));
    }
    if !suspended.is_empty() {
        r.info(format!("flux: suspended in git: {}", suspended.join(", ")));
    }
}

/// The manager that set `spec.suspend` with an Update, unless an Apply (git)
/// owns it too: the same value from both shares the field. Requires
/// `--show-managed-fields`; without managedFields it can't tell, and says
/// nothing.
fn suspended_by_hand(k: &Value) -> Option<String> {
    let owners: Vec<&Value> = k
        .pointer("/metadata/managedFields")?
        .as_array()?
        .iter()
        .filter(|m| m.pointer("/fieldsV1/f:spec/f:suspend").is_some())
        .collect();
    if owners.iter().any(|m| str_at(m, "/operation") == "Apply") {
        return None;
    }
    owners.first().map(|m| str_at(m, "/manager").to_string())
}

/// The artifact Flux syncs is verified against a pinned signing identity, and
/// verification is passing. Ordered weakest-first, each returning early: no
/// verification, verification that accepts anyone, verification failing.
pub fn source_verified(repo: &Value, r: &mut Report) {
    let Some(verify) = repo.pointer("/spec/verify").filter(|v| !v.is_null()) else {
        r.fail("the config artifact is NOT signature-verified (no spec.verify)");
        return;
    };
    if verify
        .get("matchOIDCIdentity")
        .and_then(Value::as_array)
        .is_none_or(Vec::is_empty)
    {
        r.fail(
            "cosign verification has no matchOIDCIdentity: it accepts ANY valid Sigstore signature",
        );
        return;
    }
    match condition(repo, "SourceVerified") {
        Some(c) if str_at(c, "/status") == "True" => {
            r.hold("supply chain: artifact signature verified against the pinned identity");
        }
        other => {
            let msg = other.map_or("no SourceVerified condition", |c| str_at(c, "/message"));
            r.fail(format!("artifact signature NOT verified: {msg}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ns(name: &str, enforce: Option<&str>) -> Value {
        let mut labels = serde_json::Map::new();
        if let Some(l) = enforce {
            labels.insert("pod-security.kubernetes.io/enforce".into(), json!(l));
        }
        json!({"metadata": {"name": name, "labels": labels}})
    }
    fn list(v: Vec<Value>) -> Value {
        json!({ "items": v })
    }

    #[test]
    fn unlabelled_namespace_fails() {
        let mut r = Report::default();
        pod_security(&list(vec![ns("apps", None)]), Role::Workload, &mut r);
        assert_eq!(r.failed.len(), 1);
        assert!(r.failed[0].contains("NO Pod Security"));
    }

    #[test]
    fn decided_exceptions_hold_and_lower_than_decided_fails() {
        let mut r = Report::default();
        let n = list(vec![
            ns("kube-system", Some("privileged")),
            ns("apps", Some("restricted")),
            ns("k0s-autopilot", None),
        ]);
        pod_security(&n, Role::Workload, &mut r);
        assert_eq!(r.held.len(), 1, "{r:?}");
        assert!(r.held[0].starts_with("pod security: 2 namespaces enforced"));
        assert_eq!(r.info.len(), 1, "unlabelled by decision is info: {r:?}");

        let mut r = Report::default();
        let decided = [("default", "baseline", "test")];
        pod_security_against(
            &list(vec![ns("default", Some("privileged"))]),
            &decided,
            &mut r,
        );
        assert!(r.failed[0].contains("decided no lower than baseline"));
    }

    #[test]
    fn undecided_privileged_namespace_fails() {
        let mut r = Report::default();
        pod_security(
            &list(vec![ns("apps", Some("privileged"))]),
            Role::Workload,
            &mut r,
        );
        assert!(r.failed[0].contains("apps (privileged, not a platform decision)"));
    }

    fn policy(ns: &str, egress: Value) -> Value {
        json!({"metadata": {"namespace": ns, "name": "deny"},
               "spec": {"podSelector": {}, "policyTypes": ["Ingress", "Egress"], "egress": egress}})
    }

    #[test]
    fn allow_all_egress_is_not_default_deny() {
        let n = list(vec![ns("apps", Some("restricted"))]);
        let mut r = Report::default();
        default_deny(
            &n,
            &list(vec![policy("apps", json!([{}]))]),
            Role::Workload,
            &mut r,
        );
        assert_eq!(r.failed.len(), 1);
        let mut r = Report::default();
        default_deny(
            &n,
            &list(vec![policy("apps", json!([]))]),
            Role::Workload,
            &mut r,
        );
        assert_eq!(r.held.len(), 1);
    }

    #[test]
    fn cluster_admin_flags_new_subjects() {
        let b = list(vec![json!({"roleRef": {"name": "cluster-admin"},
            "subjects": [{"kind": "Group", "name": "system:masters"},
                         {"kind": "ServiceAccount", "name": "helm-controller"}]})]);
        let mut r = Report::default();
        cluster_admin(&b, Role::Management, &mut r);
        assert_eq!(
            r.failed,
            vec!["UNEXPECTED cluster-admin subjects: ServiceAccount/helm-controller"]
        );
    }

    fn ks(name: &str, suspend: bool, ready: Option<(&str, &str)>) -> Value {
        let conds = ready.map_or(
            json!([]),
            |(s, reason)| json!([{"type": "Ready", "status": s, "reason": reason}]),
        );
        json!({"metadata": {"name": name, "namespace": "flux-system"},
               "spec": {"suspend": suspend}, "status": {"conditions": conds}})
    }

    #[test]
    fn flux_states() {
        let mut r = Report::default();
        flux(
            &list(vec![
                ks("a", false, Some(("True", "ReconciliationSucceeded"))),
                ks("b", false, Some(("False", "DependencyNotReady"))),
                ks("c", true, None),
            ]),
            &mut r,
        );
        assert_eq!(r.held.len(), 1);
        assert!(r.held[0].contains("1 mid-reconcile"));
        assert_eq!(r.info.len(), 1, "suspended is info, not counted");

        // The same suspension, set by hand: a finding, naming who.
        let mut hand = ks("c", true, None);
        hand["metadata"]["managedFields"] = json!([
            {"manager": "kustomize-controller", "operation": "Apply",
             "fieldsV1": {"f:spec": {"f:path": {}}}},
            {"manager": "kubectl-patch", "operation": "Update",
             "fieldsV1": {"f:spec": {"f:suspend": {}}}}]);
        let mut r = Report::default();
        flux(&list(vec![hand]), &mut r);
        assert_eq!(
            r.failed,
            vec!["Flux Kustomizations suspended outside git: flux-system/c (by kubectl-patch)"]
        );

        // Suspended by Flux applying git: still info.
        let mut git = ks("c", true, None);
        git["metadata"]["managedFields"] = json!([
            {"manager": "kustomize-controller", "operation": "Apply",
             "fieldsV1": {"f:spec": {"f:suspend": {}}}}]);
        let mut r = Report::default();
        flux(&list(vec![git]), &mut r);
        assert!(r.failed.is_empty());
        assert_eq!(r.info.len(), 1);

        let mut r = Report::default();
        flux(
            &list(vec![
                ks("a", false, None),
                ks("b", false, Some(("False", "BuildFailed"))),
            ]),
            &mut r,
        );
        assert!(r.failed[0].contains("a (no Ready condition)"));
        assert!(r.failed[0].contains("b (BuildFailed)"));
    }

    #[test]
    fn source_verification_is_ordered() {
        let mut r = Report::default();
        source_verified(&json!({"spec": {}}), &mut r);
        assert!(r.failed[0].contains("NOT signature-verified"));

        let mut r = Report::default();
        source_verified(&json!({"spec": {"verify": {"provider": "cosign"}}}), &mut r);
        assert!(r.failed[0].contains("ANY valid Sigstore"));

        let repo = json!({"spec": {"verify": {"matchOIDCIdentity": [{"issuer": "x", "subject": "y"}]}},
                          "status": {"conditions": [{"type": "SourceVerified", "status": "True"}]}});
        let mut r = Report::default();
        source_verified(&repo, &mut r);
        assert_eq!(r.held.len(), 1);
    }
}
