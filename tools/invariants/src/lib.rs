//! Asserts the GPU platform blueprint's invariants: that it works, not merely
//! that it runs.
//!
//! The approach is Invariant Platform's (github.com/InvariantPlatform/cluster,
//! MIT; `report` and `posture` adapt its code): decisions are pure functions
//! over what `kubectl` returns, findings are held / failed / info and only the
//! first two count, and every check is written against a failure that really
//! happened. See docs: reference/invariants.

pub mod expected;
pub mod host;
pub mod json;
pub mod posture;
pub mod report;
pub mod verify;
