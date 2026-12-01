//! What a run found, per scope (a cluster or the host).
//!
//! Adapted from Invariant Platform's `posture::Report`
//! (github.com/InvariantPlatform/cluster, MIT): three kinds of line, and only
//! one of them is counted. An invariant that holds is a `held` line; one that
//! does not is a `failed` line; anything worth saying that cannot fail (a
//! check with nothing to check, a suspended Kustomization) is `info`, printed
//! but never counted, so it can't inflate the number that holds.

use serde_json::{Value, json};

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub held: Vec<String>,
    pub failed: Vec<String>,
    pub info: Vec<String>,
}

impl Report {
    pub fn hold(&mut self, s: impl Into<String>) {
        self.held.push(s.into());
    }
    pub fn fail(&mut self, s: impl Into<String>) {
        self.failed.push(s.into());
    }
    pub fn info(&mut self, s: impl Into<String>) {
        self.info.push(s.into());
    }
}

/// A report per scope, in the order they were checked.
#[derive(Debug, Default)]
pub struct Run {
    pub scopes: Vec<(String, Report)>,
}

impl Run {
    pub fn asserted(&self) -> usize {
        self.scopes
            .iter()
            .map(|(_, r)| r.held.len() + r.failed.len())
            .sum()
    }
    pub fn held(&self) -> usize {
        self.scopes.iter().map(|(_, r)| r.held.len()).sum()
    }
    pub fn ok(&self) -> bool {
        self.scopes.iter().all(|(_, r)| r.failed.is_empty())
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        for (scope, r) in &self.scopes {
            out.push_str(&format!("{scope}\n"));
            for l in &r.held {
                out.push_str(&format!("  [PASS] {l}\n"));
            }
            for l in &r.failed {
                out.push_str(&format!("  [FAIL] {l}\n"));
            }
            for l in &r.info {
                out.push_str(&format!("  [ -- ] {l}\n"));
            }
        }
        out.push_str(&format!(
            "{} of {} invariants hold\n",
            self.held(),
            self.asserted()
        ));
        out
    }

    pub fn json(&self) -> Value {
        let scopes: Vec<Value> = self
            .scopes
            .iter()
            .map(|(s, r)| json!({"scope": s, "held": r.held, "failed": r.failed, "info": r.info}))
            .collect();
        json!({"held": self.held(), "asserted": self.asserted(), "ok": self.ok(), "scopes": scopes})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_is_never_counted() {
        let mut r = Report::default();
        r.hold("a");
        r.info("nothing to check");
        let run = Run {
            scopes: vec![("mgmt".into(), r)],
        };
        assert_eq!((run.held(), run.asserted()), (1, 1));
        assert!(run.ok());
    }

    #[test]
    fn one_failure_fails_the_run() {
        let mut a = Report::default();
        a.hold("x");
        let mut b = Report::default();
        b.fail("y");
        let run = Run {
            scopes: vec![("mgmt".into(), a), ("host".into(), b)],
        };
        assert!(!run.ok());
        assert!(run.text().ends_with("1 of 2 invariants hold\n"));
    }
}
