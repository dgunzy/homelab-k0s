//! The hypervisor host's invariants: what this week's outages were made of.
//! Pure decisions over probes `main.rs` collects from sysfs and systemd.
//! `failed_units` follows Invariant Platform's `check_failed_units`: a failed
//! unit is a finding, not a footnote.

use crate::expected::PROVIDER_TOKEN_MIN_TTL_SECS;
use crate::report::Report;

/// Each declared GPU function is bound to vfio-pci, never a host driver.
/// `bound` is (PCI address, driver or "" when unbound).
pub fn gpu_on_vfio(bound: &[(String, String)], r: &mut Report) {
    if bound.is_empty() {
        r.info("gpu: no passthrough GPU declared for this host");
        return;
    }
    let bad: Vec<String> = bound
        .iter()
        .filter(|(_, d)| d != "vfio-pci")
        .map(|(a, d)| format!("{a} ({})", if d.is_empty() { "no driver" } else { d }))
        .collect();
    if bad.is_empty() {
        r.hold(format!("gpu: {} functions on vfio-pci", bound.len()));
    } else {
        r.fail(format!("GPU functions not on vfio-pci: {}", bad.join(", ")));
    }
}

/// The provider's token has life left; it renews at half-life while running.
/// `ttl` is None when the token can't be read (not root): info, not a pass.
pub fn provider_token(ttl: Option<i64>, r: &mut Report) {
    match ttl {
        None => r.info("provider token: not readable here (run as root to check)"),
        Some(t) if t >= PROVIDER_TOKEN_MIN_TTL_SECS => {
            r.hold(format!("provider token: valid for {}h", t / 3600));
        }
        Some(t) if t > 0 => r.fail(format!(
            "provider token expires in {}m and isn't being renewed",
            t / 60
        )),
        Some(_) => r.fail("provider token EXPIRED: the host provider can't reach the cluster"),
    }
}

/// No VM was OOM-killed inside banlieue's slices since the last run. `lines`
/// are kernel log lines; a kill logs `oom-kill:...,oom_memcg=<cgroup>,
/// task_memcg=<cgroup>/<unit>,...`.
/// WHY: the guests' slice was capped at 2 GiB while a 3 GiB Cluster API worker
/// ran in it; the kernel killed the worker's VMM every few minutes, and all
/// anything else saw was a konnectivity agent that never settled.
pub fn guest_oom_kills(lines: &[String], window: &str, r: &mut Report) {
    let mut killed: Vec<String> = lines
        .iter()
        .filter(|l| l.contains("oom-kill:") && l.contains("oom_memcg=/banlieue.slice"))
        .filter_map(|l| {
            let task = l.split("task_memcg=").nth(1)?.split(',').next()?;
            let limit = l.split("oom_memcg=").nth(1)?.split(',').next()?;
            Some(format!(
                "{} (limit: {})",
                task.rsplit('/').next().unwrap_or(task),
                limit.rsplit('/').next().unwrap_or(limit)
            ))
        })
        .collect();
    if killed.is_empty() {
        r.hold(format!("memory: no VM OOM-killed in the last {window}"));
    } else {
        let n = killed.len();
        killed.sort();
        killed.dedup();
        r.fail(format!(
            "memory: {n} VM OOM kills in the last {window}: {}",
            killed.join(", ")
        ));
    }
}

/// Units the platform needs, and systemd as a whole: nothing failed.
/// `units` is (unit, active state, enabled state).
pub fn units(
    units: &[(String, String, String)],
    need_active: &[String],
    need_enabled: &[String],
    failed: &[String],
    r: &mut Report,
) {
    let state = |u: &str| units.iter().find(|(n, _, _)| n == u);
    let mut bad = vec![];
    for u in need_active {
        match state(u) {
            Some((_, a, _)) if a == "active" => {}
            Some((_, a, _)) => bad.push(format!("{u} is {a}")),
            None => bad.push(format!("{u} missing")),
        }
    }
    for u in need_enabled {
        match state(u) {
            Some((_, _, e)) if e == "enabled" => {}
            Some((_, _, e)) => bad.push(format!("{u} is {e}")),
            None => bad.push(format!("{u} missing")),
        }
    }
    if !failed.is_empty() {
        bad.push(format!("failed units: {}", failed.join(", ")));
    }
    if bad.is_empty() {
        r.hold(format!(
            "host units: {} required up, none failed",
            need_active.len() + need_enabled.len()
        ));
    } else {
        r.fail(format!("host units: {}", bad.join("; ")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_on_a_host_driver_fails() {
        let mut r = Report::default();
        gpu_on_vfio(
            &[
                ("0000:01:00.0".into(), "vfio-pci".into()),
                ("0000:01:00.1".into(), "snd_hda_intel".into()),
            ],
            &mut r,
        );
        assert_eq!(
            r.failed,
            vec!["GPU functions not on vfio-pci: 0000:01:00.1 (snd_hda_intel)"]
        );
    }

    #[test]
    fn expired_token_fails_unreadable_is_info() {
        let mut r = Report::default();
        provider_token(Some(-5), &mut r);
        provider_token(None, &mut r);
        provider_token(Some(22 * 3600), &mut r);
        assert_eq!((r.failed.len(), r.info.len(), r.held.len()), (1, 1, 1));
    }

    #[test]
    fn the_worker_killed_inside_the_guest_slice() {
        // The real line, from the host's kernel log.
        let line = "oom-kill:constraint=CONSTRAINT_MEMCG,nodemask=(null),cpuset=/,mems_allowed=0,\
            oom_memcg=/banlieue.slice/banlieue-guests.slice,\
            task_memcg=/banlieue.slice/banlieue-guests.slice/banlieue-ch@2000001.service,\
            task=cloud-hyperviso,pid=37665,uid=2000001";
        let mut r = Report::default();
        guest_oom_kills(&[line.to_string(), "unrelated".to_string()], "35m", &mut r);
        assert_eq!(
            r.failed,
            vec![
                "memory: 1 VM OOM kills in the last 35m: banlieue-ch@2000001.service (limit: banlieue-guests.slice)"
            ]
        );
        let mut r = Report::default();
        guest_oom_kills(&[], "35m", &mut r);
        assert_eq!(r.held.len(), 1);
    }

    #[test]
    fn crashlooping_provider_is_not_active() {
        // The 401 crashloop: systemd showed the provider "activating".
        let u = vec![(
            "p.service".to_string(),
            "activating".to_string(),
            "enabled".to_string(),
        )];
        let mut r = Report::default();
        units(&u, &["p.service".into()], &[], &[], &mut r);
        assert_eq!(r.failed, vec!["host units: p.service is activating"]);
    }
}
