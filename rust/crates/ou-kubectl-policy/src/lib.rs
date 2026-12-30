//! Whether OneUptime AI may run a kubectl argv, as Node decided it: the argv
//! guard (`KubectlArgvGuard`), the kubectl policy (`KubectlPolicy`) and the
//! write scope (`KubectlWriteScope`), with the JavaScript-compatible JSON
//! reader the policy reads patch bodies with, and what a cluster's allowlist
//! may hold (`describeAllowlistPatternProblem`).
//!
//! The Runner (`ou-runbook`) and the Kubernetes AI agent (`ou-agent`,
//! `--collector=k8s-ai`) both enforce it. It lives apart from the Runner so
//! the host agent builds without the server crates the Runner needs, which do
//! not all build for Windows (#14564): it is pure, and builds wherever Rust's
//! standard library does.

mod argv_guard;
pub mod js_json;
pub mod kubectl_policy;
pub mod kubectl_write_scope;
mod unattended;

pub use argv_guard::{KubectlArgvGuard, KUBECTL_DENIED_LONG_FLAGS};
pub use kubectl_policy::{KubectlCommandTier, KubectlPolicyResult};
pub use unattended::{
    allowlist_entry_problem, evaluate_command, named_object, read_allowlist_entry,
    refusal_unattended, tokenize, NamedObject,
};
