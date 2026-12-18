//! Whether OneUptime AI may run a kubectl argv, as Node decided it: the argv
//! guard (`KubectlArgvGuard`), the kubectl policy (`KubectlPolicy`) and the
//! write scope (`KubectlWriteScope`), with the JavaScript-compatible JSON
//! reader the policy reads patch bodies with.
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
pub use unattended::{evaluate_command, named_object, refusal_unattended, tokenize, NamedObject};
