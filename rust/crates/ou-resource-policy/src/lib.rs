//! What OneUptime AI may run on an infrastructure resource, as Node's resource command policy
//! decided it (`packages/Common/Utils/AiRemediation/Resource`): the tokenizer and the shared rules
//! (`ResourceCommandPolicyCore`), the dispatcher with the auto-execution ladder, the allowlist and
//! the agent's write scope (`ResourceCommandPolicy`), and each tool's own closed policy.
//!
//! The resource AI agent (`ou-agent`, `--collector=resource-ai` and `--collector=host-ai`)
//! enforces it on the argv it received before it spawns anything, as Node's agent did with its
//! byte-identical copy. It is pure, and builds wherever Rust's standard library does.
//!
//! [`shell`] is the policy for what it may run in a shell on a Runner, for the server and the
//! Runner alike.

pub mod ceph;
pub mod cloud;
pub mod cloud_catalog;
pub mod core;
pub mod database;
mod docker;
pub mod docker_engine;
pub mod docker_swarm;
pub mod govc;
pub mod host;
pub mod openstack;
pub mod policy;
pub mod proxmox;
pub mod shell;
pub mod types;
pub mod xcp_ng;
pub mod xcp_ng_filter;

pub use crate::core::{
    allowlist_pattern_matches, apply_auto_execution_ladder, denied_result,
    get_privilege_escalation_refusal, glob_matches_target, render_resource_display_command,
    tokenize_resource_command, ResourceAutoExecutionVerdict, ResourceCommandPolicyResult,
    ALLOWLIST_WILDCARD_TOKEN, MAX_COMMAND_LENGTH_CHARS, MAX_RESOURCE_COMMAND_TOKENS,
    RESOURCE_SHELL_SYNTAX_RULE,
};
pub use crate::policy::{
    describe_allowlist_pattern_problem, describe_allowlist_problems, describe_target_entry_problem,
    evaluate_argv, evaluate_command, evaluate_for_auto_execution, get_read_command_guide,
    get_write_command_guide, get_write_scope_refusal, has_tool_policy, is_broad_allowlist_pattern,
    is_protected_target, is_read_only, matches_allowlist, tool_policy, ResourceToolPolicy,
    RESOURCE_ALLOWLIST_MAX_PATTERNS, RESOURCE_ALLOWLIST_MAX_PATTERN_LENGTH,
};
pub use crate::types::{
    AiResourceType, AiResourceTypeInfo, AutoExecutionVerdict, ResourceCommandTier,
    RESOURCE_AI_ALLOW_WRITES_ENV, RESOURCE_AI_PROTECTED_TARGETS_ENV, RESOURCE_AI_WRITE_TARGETS_ENV,
};
