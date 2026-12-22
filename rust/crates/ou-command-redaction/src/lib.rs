//! What a command OneUptime AI ran printed, with the credentials in it masked: a port of Node's
//! output redactors (packages/Common/Utils/AiRemediation), held to their answers by
//! `tests/node_parity.rs`.
//!
//! - [`generic`]: `KubectlOutputRedactor` (and its copy, `GenericOutputRedactor`): Kubernetes
//!   `data` blocks, credential-like `key: value` / `key=value` pairs and flags, env pairs,
//!   `scheme://user:password@`, Bearer and Basic tokens, JWTs, PEM private keys, long base64.
//! - [`resource`]: `ResourceOutputRedactor`: each program's own hooks (a `docker inspect` Env
//!   list, a Ceph keyring, govc and Proxmox secrets, process arguments, OpenStack and Xen
//!   Orchestra secrets), then the generic rules.
//! - [`database`]: `DatabaseQueryRedactor`: the literals in query text, Redis arguments and the
//!   credentials only database output carries (the `db` program's hook).
//!
//! Over-masking is accepted; under-masking is not.

pub mod database;
pub mod generic;
mod js;
mod json;
pub mod resource;

pub use generic::{redact_kubectl_output, OutputRedaction, REDACTED_MARKER};
pub use resource::{redact_resource_command_output, redact_resource_command_output_with_count};
