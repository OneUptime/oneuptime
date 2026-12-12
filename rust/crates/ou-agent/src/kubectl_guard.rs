//! Exact security port of `KubectlArgvGuard`, `KubectlPolicy`, and `KubectlWriteScope`
//! from `agents/KubernetesAIAgent/`.
//!
//! Defence in depth — three independent pure gates checked before spawning `kubectl`:
//! 1. [`KubectlArgvGuard`]: 34 denied long flags, `as-*` prefix, 5 denied short flags,
//!    short-cluster pflag walker, file-backed `-o`/`--output`, `explain --recursive`
//!    and `patch -p` exceptions (runs across the entire argv, even after `--`).
//! 2. [`KubectlPolicy`]: 64-token cap, full flag arity & ordering check, Secret block
//!    everywhere, 20 `NEVER_DELETE_KINDS`, 24 `POD_SECURITY_PATCH_KEYS`, streaming
//!    flag block, RBAC/admission/category write blocks, and tier classification
//!    (`Read`, `SafeWrite`, `RiskyWrite`, `Denied`).
//! 3. [`KubectlWriteScope`]: protects the agent's own `pod_namespace`, enforces the
//!    `write_namespaces` allowlist, and gates node operations behind `allow_node_operations`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

/// Maximum tokens permitted in a single kubectl argv.
pub const MAX_KUBECTL_TOKENS: usize = 64;

/// All 34 long flags refused everywhere by `KubectlArgvGuard`.
pub const DENIED_LONG_FLAGS: &[&str] = &[
    "kubeconfig",
    "kuberc",
    "token",
    "server",
    "as",
    "context",
    "cluster",
    "user",
    "username",
    "password",
    "client-certificate",
    "client-key",
    "certificate-authority",
    "insecure-skip-tls-verify",
    "tls-server-name",
    "raw",
    "filename",
    "kustomize",
    "recursive",
    "template",
    "patch-file",
    "from-file",
    "from-env-file",
    "cert",
    "key",
    "cache-dir",
    "profile",
    "profile-output",
    "log-file",
    "log-dir",
    "v",
    "vmodule",
    "overrides",
    "override-type",
];

/// All 5 short flags refused everywhere by `KubectlArgvGuard`.
pub const DENIED_SHORT_FLAGS: &[char] = &['s', 'f', 'k', 'R', 'v'];

/// Value-taking short flags known to `KubectlArgvGuard`'s short-cluster walker.
pub const VALUE_TAKING_SHORT_FLAGS: &[char] = &['n', 'o', 'l', 'c', 'L', 'e', 's', 'f', 'k', 'v'];

/// All 20 cluster-level / unrecoverable kinds whose deletion is always `Denied`.
pub const NEVER_DELETE_KINDS: &[&str] = &[
    "namespace",
    "node",
    "persistentvolume",
    "persistentvolumeclaim",
    "customresourcedefinition",
    "clusterrole",
    "clusterrolebinding",
    "role",
    "rolebinding",
    "storageclass",
    "secret",
    "priorityclass",
    "apiservice",
    "mutatingwebhookconfiguration",
    "validatingwebhookconfiguration",
    "validatingadmissionpolicy",
    "validatingadmissionpolicybinding",
    "mutatingadmissionpolicy",
    "mutatingadmissionpolicybinding",
    "certificatesigningrequest",
];

/// All 24 lowercased JSON keys/paths forbidden inside any `kubectl patch` body.
pub const POD_SECURITY_PATCH_KEYS: &[&str] = &[
    "serviceaccountname",
    "serviceaccount",
    "automountserviceaccounttoken",
    "securitycontext",
    "privileged",
    "capabilities",
    "hostpath",
    "hostnetwork",
    "hostpid",
    "hostipc",
    "hostport",
    "hostusers",
    "runtimeclassname",
    "shareprocessnamespace",
    "volumes",
    "volumemounts",
    "initcontainers",
    "ephemeralcontainers",
    "command",
    "args",
    "envfrom",
    "secretkeyref",
    "secretref",
    "secretname",
];

/// Protected Kubernetes system namespaces (always escalate writes to `RiskyWrite` + `requires_human`).
pub const PROTECTED_KUBERNETES_NAMESPACES: &[&str] =
    &["kube-system", "kube-public", "kube-node-lease"];

// ============================================================================
// 1. KubectlArgvGuard (100% exact port of KubectlArgvGuard.ts)
// ============================================================================

/// Normalizes a long flag name as kubectl + guard read it: lowercase with `_` -> `-`.
pub fn normalize_long_flag_name(name: &str) -> String {
    name.to_ascii_lowercase().replace('_', "-")
}

fn is_negative_number_token(token: &str) -> bool {
    let bytes = token.as_bytes();
    bytes.len() >= 2 && bytes[0] == b'-' && bytes[1].is_ascii_digit()
}

fn is_file_backed_output_format(value: &str) -> bool {
    let format = match value.split_once('=') {
        Some((fmt, _)) => fmt,
        None => value,
    };
    format.to_ascii_lowercase().contains("file")
}

/// Independent argv guard mirroring `agents/KubernetesAIAgent/KubectlArgvGuard.ts`.
#[derive(Debug, Clone, Copy)]
pub struct KubectlArgvGuard;

impl KubectlArgvGuard {
    /// Returns the certain kubectl verb if only global `-n`/`--namespace`/`--request-timeout`
    /// and `--match-server-version` precede it; returns `None` on `--` or any other leading flag.
    pub fn get_certain_verb(args: &[String]) -> Option<&str> {
        let mut i = 0usize;
        while i < args.len() {
            let token = args[i].as_str();
            if !token.starts_with('-') || token == "-" {
                return Some(token);
            }
            if token == "--" {
                return None;
            }
            if let Some(rest) = token.strip_prefix("--") {
                let (raw_name, has_eq) = match rest.split_once('=') {
                    Some((n, _)) => (n, true),
                    None => (rest, false),
                };
                let normalized = normalize_long_flag_name(raw_name);
                if normalized == "namespace" || normalized == "request-timeout" {
                    if !has_eq {
                        i += 1;
                    }
                    i += 1;
                    continue;
                }
                if normalized == "match-server-version" {
                    i += 1;
                    continue;
                }
                return None;
            }
            if token.starts_with("-n") {
                if token == "-n" {
                    i += 1;
                }
                i += 1;
                continue;
            }
            return None;
        }
        None
    }

    /// Returns a refusal reason if any token in `args` violates the argv guard,
    /// or `None` when the argv passes this independent layer.
    pub fn get_refusal_reason(args: &[String]) -> Option<String> {
        let verb = Self::get_certain_verb(args);
        for (i, token) in args.iter().enumerate() {
            let next = args.get(i + 1).map(String::as_str).unwrap_or("");
            if !token.starts_with('-')
                || token == "-"
                || token == "--"
                || is_negative_number_token(token)
            {
                continue;
            }
            if token.starts_with("--") {
                if let Some(reason) = Self::check_long_flag(token, next, verb) {
                    return Some(reason);
                }
                continue;
            }
            if let Some(reason) = Self::check_short_cluster(token, next, verb) {
                return Some(reason);
            }
        }
        None
    }

    fn check_long_flag(token: &str, next: &str, verb: Option<&str>) -> Option<String> {
        let rest = token.strip_prefix("--").unwrap_or(token);
        let (name, inline_val) = match rest.split_once('=') {
            Some((n, v)) => (n, Some(v)),
            None => (rest, None),
        };
        let normalized = normalize_long_flag_name(name);

        if normalized == "recursive"
            && verb == Some("explain")
            && matches!(inline_val.unwrap_or(""), "" | "true" | "false")
        {
            return None;
        }

        if normalized == "overrides" || normalized == "override-type" {
            return Some(format!(
                "the --{name} flag is not allowed on this Runner (it replaces the object kubectl creates with whatever its value describes — any kind, in any namespace — so what the command changes cannot be known before it runs)"
            ));
        }

        if DENIED_LONG_FLAGS.contains(&normalized.as_str()) || normalized.starts_with("as-") {
            return Some(format!(
                "the --{name} flag is not allowed on this Runner (OneUptime AI may only use the cluster access this Runner was given, and kubectl may never read or write files on the Runner's host, use another identity, or issue raw API requests)"
            ));
        }

        if normalized == "output" {
            let val = inline_val.unwrap_or(next);
            if is_file_backed_output_format(val) {
                return Some(format!(
                    "the output format \"{val}\" reads a template file from the Runner's host and echoes its contents; only inline output formats (json, yaml, wide, name, jsonpath=..., custom-columns=..., go-template=...) are allowed"
                ));
            }
        }

        None
    }

    fn check_short_cluster(token: &str, next: &str, verb: Option<&str>) -> Option<String> {
        let body = token.strip_prefix('-').unwrap_or(token);
        let chars: Vec<(usize, char)> = body.char_indices().collect();
        for (idx, (byte_pos, ch)) in chars.iter().enumerate() {
            if *ch == '=' {
                break;
            }
            if DENIED_SHORT_FLAGS.contains(ch) {
                return Some(format!(
                    "the -{ch} flag is not allowed on this Runner (OneUptime AI may only use the cluster access this Runner was given, and kubectl may never read or write files on the Runner's host, use another identity, or issue raw API requests)"
                ));
            }
            if *ch == 'p' && verb == Some("patch") {
                break;
            }
            if VALUE_TAKING_SHORT_FLAGS.contains(ch) {
                let after_pos = byte_pos + ch.len_utf8();
                let mut val = &body[after_pos..];
                if let Some(stripped) = val.strip_prefix('=') {
                    val = stripped;
                }
                if val.is_empty() && idx + 1 == chars.len() {
                    val = next;
                }
                if *ch == 'o' && is_file_backed_output_format(val) {
                    return Some(format!(
                        "the output format \"{val}\" reads a template file from the Runner's host and echoes its contents; only inline output formats (json, yaml, wide, name, jsonpath=..., custom-columns=..., go-template=...) are allowed"
                    ));
                }
                break;
            }
        }
        None
    }
}

// ============================================================================
// 2. KubectlPolicy
// ============================================================================

/// Command safety tier assigned by [`KubectlPolicy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KubectlCommandTier {
    /// Read-only inspection.
    Read,
    /// Single-object safe change (eligible for Automatic remediation).
    SafeWrite,
    /// Wider or riskier change (requires approval unless allowlisted/bypassed).
    RiskyWrite,
    /// Never allowed to run, even with human approval.
    Denied,
}

impl KubectlCommandTier {
    /// Wire display name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "Read",
            Self::SafeWrite => "SafeWrite",
            Self::RiskyWrite => "RiskyWrite",
            Self::Denied => "Denied",
        }
    }
}

/// Evaluation verdict produced by [`KubectlPolicy::evaluate_args`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KubectlPolicyResult {
    /// Assigned tier.
    pub tier: KubectlCommandTier,
    /// Human-readable reason.
    pub reason: String,
    /// Normalized argv without leading `"kubectl"`.
    pub args: Vec<String>,
    /// Audit verb label (e.g., `"get"`, `"rollout restart"`, `"delete"`).
    pub verb: String,
    /// Rendered display command (`kubectl ...`).
    pub display_command: String,
    /// Namespace specified via `-n` / `--namespace`, if any.
    pub namespace: Option<String>,
    /// Protected namespace hit by a write, if any.
    pub protected_namespace: Option<String>,
    /// Whether this write ALWAYS requires human approval (`drain`, `taint`, Node `patch`, protected ns).
    pub requires_human: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FlagArity {
    Boolean,
    Value,
    OptionalValue,
}

static KNOWN_FLAGS: LazyLock<HashMap<&'static str, FlagArity>> = LazyLock::new(|| {
    use FlagArity::{Boolean as B, OptionalValue as O, Value as V};
    HashMap::from([
        ("n", V),
        ("namespace", V),
        ("request-timeout", V),
        ("match-server-version", B),
        ("o", V),
        ("output", V),
        ("allow-missing-template-keys", B),
        ("show-labels", B),
        ("show-kind", B),
        ("show-managed-fields", B),
        ("no-headers", B),
        ("server-print", B),
        ("ignore-not-found", B),
        ("output-watch-events", B),
        ("L", V),
        ("label-columns", V),
        ("sort-by", V),
        ("chunk-size", V),
        ("subresource", V),
        ("A", B),
        ("all-namespaces", B),
        ("all", B),
        ("l", V),
        ("selector", V),
        ("labels", V),
        ("field-selector", V),
        ("w", B),
        ("watch", B),
        ("watch-only", B),
        ("follow", B),
        ("c", V),
        ("container", V),
        ("since", V),
        ("since-time", V),
        ("tail", V),
        ("limit-bytes", V),
        ("max-log-requests", V),
        ("pod-running-timeout", V),
        ("previous", B),
        ("timestamps", B),
        ("all-containers", B),
        ("all-pods", B),
        ("ignore-errors", B),
        ("insecure-skip-tls-verify-backend", B),
        ("p", V),
        ("patch", V),
        ("prefix", V),
        ("containers", V),
        ("show-events", B),
        ("sum", B),
        ("use-protocol-buffers", B),
        ("show-capacity", B),
        ("for", V),
        ("types", V),
        ("api-group", V),
        ("categories", V),
        ("verbs", V),
        ("cached", B),
        ("namespaced", B),
        ("client", B),
        ("api-version", V),
        ("list", B),
        ("q", B),
        ("quiet", B),
        ("revision", V),
        ("to-revision", V),
        ("timeout", V),
        ("field-manager", V),
        ("replicas", V),
        ("r", V),
        ("current-replicas", V),
        ("resource-version", V),
        ("grace-period", V),
        ("pod-selector", V),
        ("skip-wait-for-delete-timeout", V),
        ("force", B),
        ("now", B),
        ("wait", B),
        ("ignore-daemonsets", B),
        ("delete-emptydir-data", B),
        ("delete-local-data", B),
        ("disable-eviction", B),
        ("overwrite", B),
        ("local", B),
        ("record", B),
        ("save-config", B),
        ("cascade", O),
        ("dry-run", O),
        ("validate", O),
        ("type", V),
        ("image", V),
        ("env", V),
        ("e", V),
        ("from", V),
        ("keys", V),
        ("limits", V),
        ("requests", V),
        ("restart", V),
        ("schedule", V),
        ("port", V),
        ("target-port", V),
        ("protocol", V),
        ("name", V),
        ("external-ip", V),
        ("cluster-ip", V),
        ("load-balancer-ip", V),
        ("overrides", V),
        ("override-type", V),
        ("session-affinity", V),
        ("min", V),
        ("max", V),
        ("cpu", V),
        ("cpu-percent", V),
        ("from-literal", V),
        ("append-hash", B),
        ("resource", V),
        ("resource-name", V),
        ("verb", V),
        ("non-resource-url", V),
        ("aggregation-rule", V),
        ("role", V),
        ("clusterrole", V),
        ("group", V),
        ("serviceaccount", V),
        ("hard", V),
        ("scopes", V),
        ("min-available", V),
        ("max-unavailable", V),
        ("value", V),
        ("global-default", B),
        ("description", V),
        ("preemption-policy", V),
        ("class", V),
        ("rule", V),
        ("annotation", V),
        ("default-backend", V),
        ("tcp", V),
        ("node-port", V),
        ("clusterip", V),
        ("docker-server", V),
        ("docker-username", V),
        ("docker-password", V),
        ("docker-email", V),
        ("windows-line-endings", B),
    ])
});

static KIND_ALIASES: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
    HashMap::from([
        ("po", "pod"),
        ("pods", "pod"),
        ("pod", "pod"),
        ("deploy", "deployment"),
        ("deployments", "deployment"),
        ("deployment", "deployment"),
        ("sts", "statefulset"),
        ("statefulsets", "statefulset"),
        ("statefulset", "statefulset"),
        ("ds", "daemonset"),
        ("daemonsets", "daemonset"),
        ("daemonset", "daemonset"),
        ("rs", "replicaset"),
        ("replicasets", "replicaset"),
        ("replicaset", "replicaset"),
        ("job", "job"),
        ("jobs", "job"),
        ("cj", "cronjob"),
        ("cronjobs", "cronjob"),
        ("cronjob", "cronjob"),
        ("no", "node"),
        ("nodes", "node"),
        ("node", "node"),
        ("ns", "namespace"),
        ("namespaces", "namespace"),
        ("namespace", "namespace"),
        ("pv", "persistentvolume"),
        ("persistentvolumes", "persistentvolume"),
        ("persistentvolume", "persistentvolume"),
        ("pvc", "persistentvolumeclaim"),
        ("persistentvolumeclaims", "persistentvolumeclaim"),
        ("persistentvolumeclaim", "persistentvolumeclaim"),
        ("sc", "storageclass"),
        ("storageclasses", "storageclass"),
        ("storageclass", "storageclass"),
        ("pc", "priorityclass"),
        ("priorityclasses", "priorityclass"),
        ("priorityclass", "priorityclass"),
        ("crd", "customresourcedefinition"),
        ("crds", "customresourcedefinition"),
        ("customresourcedefinitions", "customresourcedefinition"),
        ("customresourcedefinition", "customresourcedefinition"),
        ("csr", "certificatesigningrequest"),
        ("certificatesigningrequests", "certificatesigningrequest"),
        ("certificatesigningrequest", "certificatesigningrequest"),
        ("secrets", "secret"),
        ("secret", "secret"),
        ("roles", "role"),
        ("role", "role"),
        ("clusterroles", "clusterrole"),
        ("clusterrole", "clusterrole"),
        ("rolebindings", "rolebinding"),
        ("rolebinding", "rolebinding"),
        ("clusterrolebindings", "clusterrolebinding"),
        ("clusterrolebinding", "clusterrolebinding"),
        ("apiservices", "apiservice"),
        ("apiservice", "apiservice"),
        (
            "mutatingwebhookconfigurations",
            "mutatingwebhookconfiguration",
        ),
        (
            "mutatingwebhookconfiguration",
            "mutatingwebhookconfiguration",
        ),
        (
            "validatingwebhookconfigurations",
            "validatingwebhookconfiguration",
        ),
        (
            "validatingwebhookconfiguration",
            "validatingwebhookconfiguration",
        ),
        ("validatingadmissionpolicies", "validatingadmissionpolicy"),
        ("validatingadmissionpolicy", "validatingadmissionpolicy"),
        (
            "validatingadmissionpolicybindings",
            "validatingadmissionpolicybinding",
        ),
        (
            "validatingadmissionpolicybinding",
            "validatingadmissionpolicybinding",
        ),
        ("mutatingadmissionpolicies", "mutatingadmissionpolicy"),
        ("mutatingadmissionpolicy", "mutatingadmissionpolicy"),
        (
            "mutatingadmissionpolicybindings",
            "mutatingadmissionpolicybinding",
        ),
        (
            "mutatingadmissionpolicybinding",
            "mutatingadmissionpolicybinding",
        ),
        ("sa", "serviceaccount"),
        ("serviceaccounts", "serviceaccount"),
        ("serviceaccount", "serviceaccount"),
        ("cm", "configmap"),
        ("configmaps", "configmap"),
        ("configmap", "configmap"),
        ("svc", "service"),
        ("services", "service"),
        ("service", "service"),
        ("ing", "ingress"),
        ("ingresses", "ingress"),
        ("ingress", "ingress"),
    ])
});

static CLUSTER_SCOPED_KINDS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    HashSet::from([
        "node",
        "namespace",
        "persistentvolume",
        "componentstatus",
        "storageclass",
        "csidriver",
        "csinode",
        "volumeattachment",
        "volumeattributesclass",
        "storageversionmigration",
        "customresourcedefinition",
        "apiservice",
        "mutatingwebhookconfiguration",
        "validatingwebhookconfiguration",
        "validatingadmissionpolicy",
        "validatingadmissionpolicybinding",
        "mutatingadmissionpolicy",
        "mutatingadmissionpolicybinding",
        "clusterrole",
        "clusterrolebinding",
        "priorityclass",
        "ingressclass",
        "runtimeclass",
        "certificatesigningrequest",
        "flowschema",
        "prioritylevelconfiguration",
    ])
});

static RBAC_AND_ADMISSION_KINDS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    HashSet::from([
        "role",
        "clusterrole",
        "rolebinding",
        "clusterrolebinding",
        "mutatingwebhookconfiguration",
        "validatingwebhookconfiguration",
        "validatingadmissionpolicy",
        "validatingadmissionpolicybinding",
        "mutatingadmissionpolicy",
        "mutatingadmissionpolicybinding",
        "apiservice",
        "customresourcedefinition",
    ])
});

static RESOURCE_CATEGORIES: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    HashSet::from([
        "all",
        "api-extensions",
        "crossplane",
        "managed",
        "composite",
        "claim",
        "knative",
        "serving",
        "eventing",
        "istio-io",
        "networking-istio-io",
        "security-istio-io",
        "telemetry-istio-io",
        "extensions-istio-io",
        "gateway-api",
        "cert-manager",
        "kyverno",
        "cluster-api",
        "tekton",
        "tekton-pipelines",
    ])
});

const RESERVED_KEY_DOMAINS: &[&str] = &[
    "kubernetes.io",
    "k8s.io",
    "gatekeeper.sh",
    "kyverno.io",
    "argoproj.io",
    "eks.amazonaws.com",
    "iam.gke.io",
    "azure.workload.identity",
];

fn lookup_flag_arity(name: &str, verb: Option<&str>) -> Option<FlagArity> {
    if let Some(v) = verb {
        match (v, name) {
            ("logs", "p" | "prefix") => return Some(FlagArity::Boolean),
            ("top", "containers") => return Some(FlagArity::Boolean),
            ("explain", "recursive") => return Some(FlagArity::Boolean),
            _ => {}
        }
    }
    KNOWN_FLAGS.get(name).copied()
}

/// Normalizes a kind token (e.g., `deployments.apps`, `po`, `Secret`, `secrets.v1.`) to its
/// canonical singular lowercased resource name.
pub fn normalize_kind(raw: &str) -> String {
    let base = raw
        .split('.')
        .next()
        .unwrap_or(raw)
        .trim()
        .to_ascii_lowercase();
    KIND_ALIASES
        .get(base.as_str())
        .map(|s| (*s).to_string())
        .unwrap_or(base)
}

fn is_custom_group_borrowing_builtin(raw_kind: &str) -> bool {
    let lower = raw_kind.trim().to_ascii_lowercase();
    let Some((base, rest)) = lower.split_once('.') else {
        return false;
    };
    if rest.is_empty() || rest == "v1." || rest == "v1" {
        return false;
    }
    let norm = KIND_ALIASES.get(base).copied().unwrap_or(base);
    let expected_group = match norm {
        "pod" | "node" | "namespace" | "persistentvolume" | "secret" => "",
        "deployment" | "statefulset" | "daemonset" | "replicaset" => "apps",
        "job" | "cronjob" => "batch",
        "storageclass" | "csidriver" | "csinode" | "volumeattachment" => "storage.k8s.io",
        "customresourcedefinition" => "apiextensions.k8s.io",
        "clusterrole" | "clusterrolebinding" | "role" | "rolebinding" => {
            "rbac.authorization.k8s.io"
        }
        _ => return false,
    };
    let group = rest
        .split_once('.')
        .filter(|(first, _)| {
            first.starts_with('v')
                && first[1..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_digit())
        })
        .map_or(rest, |(_, g)| g);
    if expected_group.is_empty() {
        !group.is_empty()
    } else {
        group != expected_group && !expected_group.starts_with(&format!("{group}."))
    }
}

fn render_display_command(args: &[String]) -> String {
    let mut parts = Vec::with_capacity(args.len() + 1);
    parts.push("kubectl".to_string());
    for a in args {
        if a.is_empty() {
            parts.push("''".to_string());
        } else if a.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'_' | b'@' | b'%' | b'+' | b'=' | b':' | b',' | b'.' | b'/' | b'-'
                )
        }) {
            parts.push(a.clone());
        } else {
            parts.push(format!("'{}'", a.replace('\'', "'\\''")));
        }
    }
    parts.join(" ")
}

#[derive(Debug, Default)]
struct ParsedArgv {
    positionals: Vec<String>,
    flags: Vec<(String, Option<String>)>,
    namespaces: Vec<String>,
    all_namespaces: bool,
    has_selector_or_all: bool,
}

fn parse_kubectl_argv(args: &[String]) -> Result<ParsedArgv, String> {
    if args.is_empty() {
        return Err("empty kubectl command".to_string());
    }
    if args.len() > MAX_KUBECTL_TOKENS {
        return Err(format!(
            "kubectl command has {} tokens, exceeding the {MAX_KUBECTL_TOKENS}-token limit",
            args.len()
        ));
    }
    let mut parsed = ParsedArgv::default();
    let mut after_double_dash = false;
    let mut i = 0usize;

    while i < args.len() {
        let token = &args[i];
        if after_double_dash
            || !token.starts_with('-')
            || token == "-"
            || is_negative_number_token(token)
        {
            parsed.positionals.push(token.clone());
            i += 1;
            continue;
        }
        if token == "--" {
            after_double_dash = true;
            i += 1;
            continue;
        }
        let verb = parsed.positionals.first().cloned();

        if let Some(rest) = token.strip_prefix("--") {
            let (raw_name, inline_val) = match rest.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (rest, None),
            };
            let name = normalize_long_flag_name(raw_name);
            if verb.is_none()
                && !matches!(
                    name.as_str(),
                    "namespace" | "request-timeout" | "match-server-version"
                )
            {
                return Err(format!(
                    "flag --{raw_name} may not appear before the kubectl verb"
                ));
            }
            let Some(arity) = lookup_flag_arity(&name, verb.as_deref()) else {
                return Err(format!("flag --{raw_name} is not allowed"));
            };
            let val = match arity {
                FlagArity::Boolean | FlagArity::OptionalValue => inline_val,
                FlagArity::Value => match inline_val {
                    Some(v) => Some(v),
                    None => {
                        i += 1;
                        let next = args
                            .get(i)
                            .ok_or_else(|| format!("flag --{raw_name} requires a value"))?;
                        Some(next.clone())
                    }
                },
            };
            record_parsed_flag(&mut parsed, name, val)?;
            i += 1;
            continue;
        }

        // Short flag cluster
        let body = token.strip_prefix('-').unwrap_or("");
        let chars: Vec<(usize, char)> = body.char_indices().collect();
        let mut idx = 0usize;
        while idx < chars.len() {
            let (bpos, ch) = chars[idx];
            let name = ch.to_string();
            if verb.is_none() && ch != 'n' {
                return Err(format!("flag -{ch} may not appear before the kubectl verb"));
            }
            let Some(arity) = lookup_flag_arity(&name, verb.as_deref()) else {
                return Err(format!("flag -{ch} is not allowed"));
            };
            let after_pos = bpos + ch.len_utf8();
            let rest_str = &body[after_pos..];
            if let Some(eq_val) = rest_str.strip_prefix('=') {
                record_parsed_flag(&mut parsed, name, Some(eq_val.to_string()))?;
                break;
            }
            match arity {
                FlagArity::Boolean | FlagArity::OptionalValue => {
                    record_parsed_flag(&mut parsed, name, None)?;
                    idx += 1;
                }
                FlagArity::Value => {
                    let val = if !rest_str.is_empty() {
                        rest_str.to_string()
                    } else {
                        i += 1;
                        args.get(i)
                            .ok_or_else(|| format!("flag -{ch} requires a value"))?
                            .clone()
                    };
                    record_parsed_flag(&mut parsed, name, Some(val))?;
                    break;
                }
            }
        }
        i += 1;
    }

    if parsed.namespaces.len() > 1 {
        return Err("namespace flag (-n/--namespace) may only be specified once".to_string());
    }
    Ok(parsed)
}

fn record_parsed_flag(
    parsed: &mut ParsedArgv,
    name: String,
    val: Option<String>,
) -> Result<(), String> {
    if matches!(name.as_str(), "w" | "watch" | "watch-only" | "follow") {
        let is_explicit_false = val
            .as_deref()
            .is_some_and(|v| v.eq_ignore_ascii_case("false"));
        if !is_explicit_false {
            return Err(format!(
                "streaming flag --{name} is not allowed (pass --{name}=false if needed)"
            ));
        }
    }
    if name == "n" || name == "namespace" {
        // Both spellings take a value, so the parser always hands one over here.
        parsed.namespaces.extend(val.clone());
    }
    if (name == "A" || name == "all-namespaces")
        && !val
            .as_deref()
            .is_some_and(|v| v.eq_ignore_ascii_case("false"))
    {
        parsed.all_namespaces = true;
        parsed.has_selector_or_all = true;
    }
    if matches!(
        name.as_str(),
        "all" | "l" | "selector" | "field-selector" | "labels"
    ) {
        parsed.has_selector_or_all = true;
    }
    if name == "o" || name == "output" {
        let out_val = val.as_deref().unwrap_or("");
        if is_file_backed_output_format(out_val) {
            return Err(format!(
                "file-backed output format \"{out_val}\" is not allowed"
            ));
        }
    }
    parsed.flags.push((name, val));
    Ok(())
}

/// Validates a JSON patch body against all 24 `POD_SECURITY_PATCH_KEYS`, AppArmor
/// annotations, Pod Security Admission labels, RBAC aggregation labels, and pod-spec replacements.
pub fn find_patch_body_problem(raw_body: &str) -> Option<String> {
    let parsed: Value = match serde_json::from_str(raw_body) {
        Ok(v) => v,
        Err(_) => {
            return Some(
                "kubectl patch body must be valid JSON (YAML patch bodies are refused)".to_string(),
            );
        }
    };
    if let Some(arr) = parsed.as_array() {
        for op in arr {
            if let Some(path) = op.get("path").and_then(Value::as_str) {
                for seg in path.split('/').filter(|s| !s.is_empty()) {
                    let decoded = seg.replace("~1", "/").replace("~0", "~");
                    if let Some(problem) = check_patch_key_name(&decoded) {
                        return Some(problem);
                    }
                }
                let lower_path = path.to_ascii_lowercase();
                if matches!(
                    op.get("op").and_then(Value::as_str),
                    Some("replace" | "remove")
                ) && (lower_path == "/spec"
                    || lower_path == "/spec/template"
                    || lower_path == "/spec/template/spec"
                    || lower_path.starts_with("/spec/template/spec/containers")
                    || lower_path.starts_with("/spec/containers"))
                {
                    return Some(format!(
                        "JSON patch cannot replace or remove pod spec path \"{path}\""
                    ));
                }
            }
            if let Some(val) = op.get("value") {
                if let Some(p) = walk_patch_json(val) {
                    return Some(p);
                }
            }
        }
        return None;
    }
    walk_patch_json(&parsed)
}

fn check_patch_key_name(key: &str) -> Option<String> {
    let lower = key.to_ascii_lowercase();
    if POD_SECURITY_PATCH_KEYS.contains(&lower.as_str()) {
        return Some(format!(
            "patch body touches restricted pod security field \"{key}\""
        ));
    }
    if lower == "$patch" || lower == "$retainkeys" || lower == "$setelementorder" {
        return Some(format!(
            "strategic-merge directive \"{key}\" is not allowed in patch bodies"
        ));
    }
    if lower.contains("pod-security.kubernetes.io") {
        return Some("Pod Security Admission labels cannot be modified".to_string());
    }
    if lower.contains("apparmor.security.beta.kubernetes.io") {
        return Some("AppArmor annotations cannot be modified in patch bodies".to_string());
    }
    if lower.starts_with("rbac.authorization.k8s.io/aggregate-to-") {
        return Some("ClusterRole aggregation labels cannot be modified".to_string());
    }
    None
}

fn walk_patch_json(value: &Value) -> Option<String> {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                if let Some(problem) = check_patch_key_name(k) {
                    return Some(problem);
                }
                if let Some(problem) = walk_patch_json(v) {
                    return Some(problem);
                }
            }
            None
        }
        Value::Array(arr) => {
            for item in arr {
                if let Some(problem) = walk_patch_json(item) {
                    return Some(problem);
                }
            }
            None
        }
        _ => None,
    }
}

fn extract_object_kinds_and_names(
    verb: &str,
    subcommand: &str,
    positionals: &[String],
) -> Vec<(String, String, Option<String>)> {
    let start = if matches!(verb, "rollout" | "set") {
        2
    } else {
        1
    };
    let mut tokens: Vec<&str> = positionals.iter().skip(start).map(String::as_str).collect();
    if matches!(verb, "label" | "annotate" | "taint")
        || (verb == "set" && matches!(subcommand, "image" | "env"))
    {
        if let Some(pos) = tokens
            .iter()
            .position(|t| t.contains('=') || t.ends_with('-'))
        {
            tokens.truncate(pos);
        }
    } else if verb == "set" && subcommand == "selector" && !tokens.is_empty() {
        tokens.pop();
    }
    if tokens.is_empty() {
        return Vec::new();
    }
    // Check if slash form `kind/name`
    if tokens.iter().any(|t| t.contains('/')) {
        let mut out = Vec::new();
        for tok in tokens {
            if let Some((raw_kind, name)) = tok.split_once('/') {
                for k in raw_kind.split(',') {
                    out.push((
                        k.to_string(),
                        normalize_kind(k),
                        if name.is_empty() {
                            None
                        } else {
                            Some(name.to_string())
                        },
                    ));
                }
            } else {
                for k in tok.split(',') {
                    out.push((k.to_string(), normalize_kind(k), None));
                }
            }
        }
        return out;
    }
    let raw_kind = tokens[0];
    let names = &tokens[1..];
    let mut out = Vec::new();
    for k in raw_kind.split(',') {
        if names.is_empty() {
            out.push((k.to_string(), normalize_kind(k), None));
        } else {
            for name in names {
                out.push((k.to_string(), normalize_kind(k), Some((*name).to_string())));
            }
        }
    }
    out
}

fn has_reserved_or_denied_label_key(pairs: &[&str]) -> (Option<String>, bool) {
    let mut is_reserved = false;
    for pair in pairs {
        let key = pair
            .split_once('=')
            .map_or_else(|| pair.trim_end_matches('-'), |(k, _)| k)
            .to_ascii_lowercase();
        if key.contains("pod-security.kubernetes.io") {
            return (
                Some("Pod Security Admission labels cannot be modified".to_string()),
                true,
            );
        }
        if key.starts_with("rbac.authorization.k8s.io/aggregate-to-") {
            return (
                Some("ClusterRole aggregation labels cannot be modified".to_string()),
                true,
            );
        }
        if let Some((domain, _)) = key.split_once('/') {
            if RESERVED_KEY_DOMAINS
                .iter()
                .any(|d| domain == *d || domain.ends_with(&format!(".{d}")))
            {
                is_reserved = true;
            }
        }
    }
    (None, is_reserved)
}

/// Pure policy engine mirroring `agents/KubernetesAIAgent/Common/Utils/AiRemediation/KubectlPolicy.ts`.
#[derive(Debug, Clone, Copy)]
pub struct KubectlPolicy;

impl KubectlPolicy {
    /// Evaluates a kubectl argv (without leading `"kubectl"`) and assigns its tier & metadata.
    pub fn evaluate_args(raw_args: &[String]) -> KubectlPolicyResult {
        let args: Vec<String> = if raw_args
            .first()
            .is_some_and(|w| w.eq_ignore_ascii_case("kubectl"))
        {
            raw_args[1..].to_vec()
        } else {
            raw_args.to_vec()
        };
        let display = render_display_command(&args);
        let denied = |reason: String| KubectlPolicyResult {
            tier: KubectlCommandTier::Denied,
            reason,
            args: args.clone(),
            verb: String::new(),
            display_command: display.clone(),
            namespace: None,
            protected_namespace: None,
            requires_human: false,
        };

        if let Some(guard_err) = KubectlArgvGuard::get_refusal_reason(&args) {
            return denied(guard_err);
        }
        let parsed = match parse_kubectl_argv(&args) {
            Ok(p) => p,
            Err(err) => return denied(err),
        };
        let Some(verb) = parsed.positionals.first().map(String::as_str) else {
            return denied("no kubectl verb was given".to_string());
        };
        if verb != verb.to_ascii_lowercase() {
            return denied(format!("kubectl verb \"{verb}\" must be lowercase"));
        }

        let subcommand = parsed.positionals.get(1).map(String::as_str).unwrap_or("");
        let ns = parsed.namespaces.first().cloned();

        // Read-only verbs
        let is_read = matches!(
            verb,
            "get"
                | "describe"
                | "logs"
                | "top"
                | "events"
                | "api-resources"
                | "api-versions"
                | "version"
                | "explain"
        ) || (verb == "cluster-info"
            && (subcommand.is_empty() || subcommand == "dump"))
            || (verb == "auth" && matches!(subcommand, "can-i" | "whoami"));

        // Block Secret objects everywhere
        if matches!(
            verb,
            "get"
                | "describe"
                | "delete"
                | "label"
                | "annotate"
                | "patch"
                | "scale"
                | "autoscale"
                | "expose"
                | "taint"
                | "rollout"
                | "set"
        ) {
            let objects = extract_object_kinds_and_names(verb, subcommand, &parsed.positionals);
            for (_, norm_kind, _) in &objects {
                if norm_kind == "secret" {
                    return denied(
                        "Secret objects are off-limits in every kubectl verb".to_string(),
                    );
                }
            }
        }

        if is_read {
            let verb_label = if matches!(verb, "auth" | "cluster-info") && !subcommand.is_empty() {
                format!("{verb} {subcommand}")
            } else {
                verb.to_string()
            };
            return KubectlPolicyResult {
                tier: KubectlCommandTier::Read,
                reason: format!("kubectl {verb_label} is read-only"),
                args,
                verb: verb_label,
                display_command: display,
                namespace: ns,
                protected_namespace: None,
                requires_human: false,
            };
        }

        // Write verbs check
        let is_known_write = matches!(
            verb,
            "rollout"
                | "delete"
                | "scale"
                | "cordon"
                | "uncordon"
                | "label"
                | "annotate"
                | "patch"
                | "set"
                | "taint"
                | "drain"
                | "create"
                | "expose"
                | "autoscale"
        );
        if !is_known_write {
            return denied(format!("kubectl verb \"{verb}\" is not allowed"));
        }

        // `--overrides` / `--override-type` never get this far: the argv guard at the top of
        // this function refuses them for every verb.
        let objects = extract_object_kinds_and_names(verb, subcommand, &parsed.positionals);
        for (_, norm_kind, _) in &objects {
            if RESOURCE_CATEGORIES.contains(norm_kind.as_str()) {
                return denied(format!(
                    "resource category \"{norm_kind}\" is not allowed in a write command"
                ));
            }
            if RBAC_AND_ADMISSION_KINDS.contains(norm_kind.as_str()) {
                return denied(format!(
                    "writing to RBAC or admission/API-extension kind \"{norm_kind}\" is denied"
                ));
            }
        }

        // Compute protected namespace escalation
        let mut protected_ns = ns
            .as_deref()
            .map(|s| s.to_ascii_lowercase())
            .filter(|s| PROTECTED_KUBERNETES_NAMESPACES.contains(&s.as_str()));
        let all_objects_builtin_cluster_scoped = !objects.is_empty()
            && objects.iter().all(|(raw, norm, _)| {
                CLUSTER_SCOPED_KINDS.contains(norm.as_str())
                    && !is_custom_group_borrowing_builtin(raw)
            });
        if all_objects_builtin_cluster_scoped {
            protected_ns = None;
        }
        // Targeting a protected Namespace object directly
        for (raw, norm, name_opt) in &objects {
            if norm == "namespace" && !is_custom_group_borrowing_builtin(raw) {
                let target_ns = match name_opt {
                    Some(name) if !parsed.has_selector_or_all => name,
                    _ => {
                        return denied(
                            "writes to Namespace objects must name each namespace explicitly"
                                .to_string(),
                        );
                    }
                };
                let lower = target_ns.to_ascii_lowercase();
                if PROTECTED_KUBERNETES_NAMESPACES.contains(&lower.as_str()) {
                    protected_ns = Some(lower);
                }
            }
        }

        let mut tier = KubectlCommandTier::RiskyWrite;
        let mut requires_human = false;
        let mut reason = format!("kubectl {verb} changes cluster state");
        let mut verb_label = verb.to_string();

        match verb {
            "rollout" => {
                verb_label = format!("rollout {subcommand}");
                match subcommand {
                    "status" | "history" => {
                        return KubectlPolicyResult {
                            tier: KubectlCommandTier::Read,
                            reason: format!("kubectl {verb_label} is read-only"),
                            args,
                            verb: verb_label,
                            display_command: display,
                            namespace: ns,
                            protected_namespace: None,
                            requires_human: false,
                        };
                    }
                    "restart" | "undo" | "pause" | "resume" => {
                        if objects.len() == 1
                            && !parsed.has_selector_or_all
                            && objects[0].2.is_some()
                            && !is_custom_group_borrowing_builtin(&objects[0].0)
                            && matches!(
                                objects[0].1.as_str(),
                                "deployment" | "statefulset" | "daemonset"
                            )
                        {
                            tier = KubectlCommandTier::SafeWrite;
                            reason =
                                format!("rollout {subcommand} on a single named {}", objects[0].1);
                        }
                    }
                    _ => return denied(format!("unknown rollout subcommand \"{subcommand}\"")),
                }
            }
            "scale" => {
                let replicas = parsed
                    .flags
                    .iter()
                    .find(|(f, _)| f == "replicas")
                    .and_then(|(_, v)| v.as_deref())
                    .and_then(|v| v.parse::<i64>().ok());
                if objects.len() == 1
                    && !parsed.has_selector_or_all
                    && objects[0].2.is_some()
                    && !is_custom_group_borrowing_builtin(&objects[0].0)
                    && matches!(
                        objects[0].1.as_str(),
                        "deployment" | "statefulset" | "replicaset"
                    )
                    && replicas.is_some_and(|n| n > 0)
                {
                    tier = KubectlCommandTier::SafeWrite;
                    reason = "scale single workload to >0 replicas".to_string();
                }
            }
            "delete" => {
                for (_, norm_kind, _) in &objects {
                    if NEVER_DELETE_KINDS.contains(&norm_kind.as_str()) {
                        return denied(format!(
                            "deleting \"{norm_kind}\" is denied by NEVER_DELETE_KINDS"
                        ));
                    }
                }
                if objects.len() == 1
                    && !parsed.has_selector_or_all
                    && objects[0].2.is_some()
                    && !is_custom_group_borrowing_builtin(&objects[0].0)
                    && objects[0].1 == "pod"
                {
                    tier = KubectlCommandTier::SafeWrite;
                    reason = "delete single named pod".to_string();
                }
            }
            "cordon" | "uncordon" => {
                if parsed.positionals.len() == 2 && !parsed.has_selector_or_all {
                    tier = KubectlCommandTier::SafeWrite;
                    reason = format!("{verb} single node");
                }
            }
            "drain" | "taint" => {
                tier = KubectlCommandTier::RiskyWrite;
                requires_human = true;
                reason = format!(
                    "kubectl {verb} affects pods across every namespace, so a human always approves it"
                );
            }
            "patch" => {
                let patch_body = parsed
                    .flags
                    .iter()
                    .find(|(f, _)| f == "p" || f == "patch")
                    .and_then(|(_, v)| v.as_deref());
                let Some(body) = patch_body else {
                    return denied(
                        "kubectl patch requires an inline -p/--patch JSON body".to_string(),
                    );
                };
                if let Some(problem) = find_patch_body_problem(body) {
                    return denied(problem);
                }
                if objects
                    .iter()
                    .any(|(raw, norm, _)| norm == "node" && !is_custom_group_borrowing_builtin(raw))
                {
                    requires_human = true;
                    reason = "kubectl patch of a Node can modify taints across all namespaces, so a human always approves it".to_string();
                }
            }
            "label" | "annotate" => {
                let pair_tokens: Vec<&str> = parsed
                    .positionals
                    .iter()
                    .skip(1)
                    .map(String::as_str)
                    .filter(|t| t.contains('=') || t.ends_with('-'))
                    .collect();
                let (denied_key, is_reserved) = has_reserved_or_denied_label_key(&pair_tokens);
                if let Some(msg) = denied_key {
                    return denied(msg);
                }
                if !is_reserved
                    && objects.len() == 1
                    && !parsed.has_selector_or_all
                    && objects[0].2.is_some()
                    && !is_custom_group_borrowing_builtin(&objects[0].0)
                    && matches!(
                        objects[0].1.as_str(),
                        "pod"
                            | "deployment"
                            | "statefulset"
                            | "daemonset"
                            | "replicaset"
                            | "job"
                            | "cronjob"
                    )
                {
                    tier = KubectlCommandTier::SafeWrite;
                    reason = format!("{verb} single pod or workload with non-reserved key");
                }
            }
            "set" => {
                verb_label = format!("set {subcommand}");
                if !matches!(subcommand, "env" | "image" | "resources" | "selector") {
                    return denied(format!("kubectl set {subcommand} is denied"));
                }
                if subcommand == "env"
                    && parsed.flags.iter().any(|(f, v)| {
                        f == "from"
                            && v.as_deref()
                                .is_some_and(|val| val.to_ascii_lowercase().starts_with("secret/"))
                    })
                {
                    return denied("kubectl set env --from=secret/... is denied".to_string());
                }
            }
            "create" => {
                verb_label = format!("create {subcommand}");
                match subcommand {
                    "secret" | "token" | "clusterrole" | "clusterrolebinding" | "role"
                    | "rolebinding" | "serviceaccount" | "sa" | "deployment" | "deploy"
                    | "cronjob" | "cj" => {
                        return denied(format!("kubectl create {subcommand} is denied"));
                    }
                    "job" => {
                        let has_from = parsed.flags.iter().any(|(f, v)| {
                            f == "from"
                                && v.as_deref().is_some_and(|val| {
                                    val.to_ascii_lowercase().starts_with("cronjob/")
                                })
                        });
                        let has_image = parsed.flags.iter().any(|(f, _)| f == "image");
                        if has_image || !has_from {
                            return denied(
                                "kubectl create job is only allowed with --from=cronjob/<name> (never --image)"
                                    .to_string(),
                            );
                        }
                    }
                    "configmap"
                    | "cm"
                    | "service"
                    | "svc"
                    | "ingress"
                    | "ing"
                    | "poddisruptionbudget"
                    | "pdb"
                    | "namespace"
                    | "ns"
                    | "priorityclass"
                    | "pc"
                    | "quota"
                    | "resourcequota" => {}
                    _ => return denied(format!("unknown create subcommand \"{subcommand}\"")),
                }
            }
            _ => {}
        }

        if let Some(ref pns) = protected_ns {
            if tier == KubectlCommandTier::SafeWrite {
                tier = KubectlCommandTier::RiskyWrite;
            }
            requires_human = true;
            reason = format!(
                "{reason}; targets protected namespace \"{pns}\", so a human always approves it"
            );
        }

        KubectlPolicyResult {
            tier,
            reason,
            args,
            verb: verb_label,
            display_command: display,
            namespace: ns,
            protected_namespace: protected_ns,
            requires_human,
        }
    }
}

// ============================================================================
// 3. KubectlWriteScope
// ============================================================================

/// Refusal code from [`KubectlWriteScope::get_refusal`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteScopeRefusalCode {
    /// Attempted a node operation while `allow_node_operations == false`.
    NodeOperations,
    /// Attempted to write in the agent's own `pod_namespace`.
    PodNamespace,
    /// Attempted to write outside `write_namespaces`.
    OutsideWriteNamespaces,
    /// Ambiguous or unparseable scope.
    Uncertain,
}

/// Refusal returned by [`KubectlWriteScope::get_refusal`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KubectlWriteScopeRefusal {
    /// Machine-readable refusal category.
    pub code: WriteScopeRefusalCode,
    /// Human-readable refusal explanation.
    pub reason: String,
}

/// Inputs to [`KubectlWriteScope::get_refusal`].
#[derive(Debug, Clone)]
pub struct WriteScopeInput<'a> {
    /// Policy evaluation result.
    pub command: &'a KubectlPolicyResult,
    /// Lowercased allowed write namespaces (empty = cluster-wide).
    pub write_namespaces: &'a [String],
    /// Lowercased pod namespace the agent runs in (protected from all writes).
    pub pod_namespace: Option<&'a str>,
    /// Whether node operations (`cordon`/`uncordon`/`drain`/`taint`/Node writes) are allowed.
    pub allow_node_operations: bool,
    /// `false` for in-cluster ServiceAccount (missing `-n` defaults to `pod_namespace`),
    /// `true` for credential kubeconfig (defaults to `"default"`).
    pub uses_credential: bool,
}

/// Write scope enforcer mirroring `agents/KubernetesAIAgent/Common/Utils/AiRemediation/KubectlWriteScope.ts`.
#[derive(Debug, Clone, Copy)]
pub struct KubectlWriteScope;

impl KubectlWriteScope {
    /// Returns `Some(refusal)` if the write command exceeds this agent's write scope,
    /// or `None` when allowed. Reads are never restricted.
    pub fn get_refusal(input: &WriteScopeInput<'_>) -> Option<KubectlWriteScopeRefusal> {
        if input.command.tier == KubectlCommandTier::Read {
            return None;
        }
        let parsed = match parse_kubectl_argv(&input.command.args) {
            Ok(p) => p,
            Err(err) => {
                return Some(KubectlWriteScopeRefusal {
                    code: WriteScopeRefusalCode::Uncertain,
                    reason: format!("write scope could not verify argv: {err}"),
                });
            }
        };
        if parsed
            .flags
            .iter()
            .any(|(f, _)| f == "overrides" || f == "override-type")
        {
            return Some(KubectlWriteScopeRefusal {
                code: WriteScopeRefusalCode::Uncertain,
                reason: "--overrides / --override-type makes the write target unreadable"
                    .to_string(),
            });
        }
        let verb = parsed.positionals.first().map(String::as_str).unwrap_or("");
        let subcommand = parsed.positionals.get(1).map(String::as_str).unwrap_or("");
        let objects = extract_object_kinds_and_names(verb, subcommand, &parsed.positionals);

        // 1. Node operations check
        let is_node_op = matches!(verb, "cordon" | "uncordon" | "drain" | "taint")
            || objects
                .iter()
                .any(|(raw, norm, _)| norm == "node" && !is_custom_group_borrowing_builtin(raw));
        if is_node_op {
            if !input.allow_node_operations {
                return Some(KubectlWriteScopeRefusal {
                    code: WriteScopeRefusalCode::NodeOperations,
                    reason: format!(
                        "\"{}\" is a node operation and node operations are disabled on this agent",
                        input.command.display_command
                    ),
                });
            }
            if matches!(verb, "cordon" | "uncordon" | "drain" | "taint")
                || objects
                    .iter()
                    .all(|(raw, norm, _)| norm == "node" && !is_custom_group_borrowing_builtin(raw))
            {
                return None;
            }
        }

        // 2. Namespace objects judged by name
        let check_ns_allowed = |target_ns: &str| -> Option<KubectlWriteScopeRefusal> {
            let lower = target_ns.trim().to_ascii_lowercase();
            if let Some(pod_ns) = input.pod_namespace {
                if !pod_ns.is_empty() && lower == pod_ns.to_ascii_lowercase() {
                    return Some(KubectlWriteScopeRefusal {
                        code: WriteScopeRefusalCode::PodNamespace,
                        reason: format!(
                            "this agent never modifies resources in its own namespace \"{pod_ns}\""
                        ),
                    });
                }
            }
            if !input.write_namespaces.is_empty()
                && !input
                    .write_namespaces
                    .iter()
                    .any(|allowed| allowed.eq_ignore_ascii_case(&lower))
            {
                return Some(KubectlWriteScopeRefusal {
                    code: WriteScopeRefusalCode::OutsideWriteNamespaces,
                    reason: format!(
                        "namespace \"{lower}\" is outside this agent's allowed write namespaces ({})",
                        input.write_namespaces.join(", ")
                    ),
                });
            }
            None
        };

        let mut has_namespaced_object = false;
        let mut has_other_cluster_scoped = false;
        if verb == "create" {
            match subcommand {
                "namespace" | "ns" => {
                    if let Some(name) = parsed.positionals.get(2) {
                        if let Some(r) = check_ns_allowed(name) {
                            return Some(r);
                        }
                    }
                }
                "priorityclass" | "pc" | "clusterrole" | "clusterrolebinding" => {
                    has_other_cluster_scoped = true;
                }
                _ => {
                    has_namespaced_object = true;
                }
            }
        } else {
            for (raw, norm, name_opt) in &objects {
                if norm == "node" && !is_custom_group_borrowing_builtin(raw) {
                    continue;
                }
                if norm == "namespace" && !is_custom_group_borrowing_builtin(raw) {
                    let Some(ns_name) = name_opt else {
                        return Some(KubectlWriteScopeRefusal {
                            code: WriteScopeRefusalCode::Uncertain,
                            reason: "namespace write does not name a namespace".to_string(),
                        });
                    };
                    if let Some(r) = check_ns_allowed(ns_name) {
                        return Some(r);
                    }
                    continue;
                }
                if CLUSTER_SCOPED_KINDS.contains(norm.as_str())
                    && !is_custom_group_borrowing_builtin(raw)
                {
                    has_other_cluster_scoped = true;
                } else {
                    has_namespaced_object = true;
                }
            }
            if objects.is_empty() {
                has_namespaced_object = true;
            }
        }

        if has_other_cluster_scoped && !input.write_namespaces.is_empty() {
            return Some(KubectlWriteScopeRefusal {
                code: WriteScopeRefusalCode::OutsideWriteNamespaces,
                reason: "cluster-scoped writes are refused when write_namespaces is restricted"
                    .to_string(),
            });
        }

        if has_namespaced_object {
            if parsed.all_namespaces {
                return Some(KubectlWriteScopeRefusal {
                    code: WriteScopeRefusalCode::OutsideWriteNamespaces,
                    reason: "writes across --all-namespaces (-A) are not permitted".to_string(),
                });
            }
            let effective_ns = parsed.namespaces.first().map(String::as_str).or({
                if input.uses_credential {
                    Some("default")
                } else {
                    input.pod_namespace
                }
            });
            match effective_ns {
                Some(ns) => {
                    if let Some(r) = check_ns_allowed(ns) {
                        return Some(r);
                    }
                }
                None if !input.write_namespaces.is_empty() => {
                    return Some(KubectlWriteScopeRefusal {
                        code: WriteScopeRefusalCode::OutsideWriteNamespaces,
                        reason: "namespaced write must specify -n <namespace>".to_string(),
                    });
                }
                None => {}
            }
        }

        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|x| (*x).to_string()).collect()
    }

    #[test]
    fn argv_guard_enforces_all_34_long_flags_as_prefix_5_shorts_file_output_and_exceptions() {
        assert_eq!(DENIED_LONG_FLAGS.len(), 34);
        assert_eq!(DENIED_SHORT_FLAGS.len(), 5);
        assert_eq!(NEVER_DELETE_KINDS.len(), 20);
        assert_eq!(POD_SECURITY_PATCH_KEYS.len(), 24);

        // Every one of the 34 long flags is refused (including uppercase and underscore spellings)
        for &flag in DENIED_LONG_FLAGS {
            let underscore = flag.replace('-', "_").to_uppercase();
            assert!(
                KubectlArgvGuard::get_refusal_reason(&s(&["get", "pods", &format!("--{flag}=x")]))
                    .is_some(),
                "expected --{flag} refused"
            );
            assert!(
                KubectlArgvGuard::get_refusal_reason(&s(&[
                    "get",
                    "pods",
                    &format!("--{underscore}=x")
                ]))
                .is_some(),
                "expected --{underscore} refused"
            );
        }

        // as-* prefix
        for f in [
            "--as-group=system:masters",
            "--as_uid=0",
            "--as-user-extra=k=v",
        ] {
            assert!(KubectlArgvGuard::get_refusal_reason(&s(&["get", "pods", f])).is_some());
        }

        // All 5 short flags alone and inside clusters
        for &ch in DENIED_SHORT_FLAGS {
            assert!(
                KubectlArgvGuard::get_refusal_reason(&s(&["get", "pods", &format!("-{ch}")]))
                    .is_some()
            );
            assert!(
                KubectlArgvGuard::get_refusal_reason(&s(&["get", "pods", &format!("-A{ch}")]))
                    .is_some()
            );
        }
        // Inline value after value-taking short flag is NOT walked as flags (`-nweb` has no denied letter; `-nfoo` has `f` inside value!)
        assert_eq!(
            KubectlArgvGuard::get_refusal_reason(&s(&["get", "pods", "-nfoo"])),
            None
        );

        // File-backed -o / --output
        for out in [
            "jsonpath-file=/var/run/secrets/kubernetes.io/serviceaccount/token",
            "go-template-file=/etc/passwd",
            "custom-columns-file=/tmp/x",
            "templatefile=/tmp/x",
        ] {
            assert!(
                KubectlArgvGuard::get_refusal_reason(&s(&["get", "pods", "-o", out])).is_some()
            );
            assert!(KubectlArgvGuard::get_refusal_reason(&s(&[
                "get",
                "pods",
                &format!("--output={out}")
            ]))
            .is_some());
            assert!(KubectlArgvGuard::get_refusal_reason(&s(&[
                "get",
                "pods",
                &format!("-o{out}")
            ]))
            .is_some());
        }
        // Inline jsonpath mentioning "file" in field path is ALLOWED
        assert_eq!(
            KubectlArgvGuard::get_refusal_reason(&s(&[
                "get",
                "pods",
                "-o",
                "jsonpath={.spec.volumes[*].hostPath.file}"
            ])),
            None
        );

        // explain --recursive exception (bare, =true, =false)
        assert_eq!(
            KubectlArgvGuard::get_refusal_reason(&s(&["explain", "pod.spec", "--recursive"])),
            None
        );
        assert_eq!(
            KubectlArgvGuard::get_refusal_reason(&s(&[
                "-n",
                "web",
                "explain",
                "pod",
                "--recursive=true"
            ])),
            None
        );
        assert!(
            KubectlArgvGuard::get_refusal_reason(&s(&["explain", "pod", "--recursive=maybe"]))
                .is_some()
        );
        assert!(KubectlArgvGuard::get_refusal_reason(&s(&["explain", "pod", "-R"])).is_some());
        assert!(
            KubectlArgvGuard::get_refusal_reason(&s(&["get", "pods", "--recursive"])).is_some()
        );

        // patch -p exception vs logs -pf denial
        assert_eq!(
            KubectlArgvGuard::get_refusal_reason(&s(&[
                "patch",
                "deploy/api",
                "-p{\"spec\":{\"replicas\":2}}"
            ])),
            None
        );
        assert!(KubectlArgvGuard::get_refusal_reason(&s(&["logs", "pod-1", "-pf"])).is_some());

        // get_certain_verb rules
        assert_eq!(
            KubectlArgvGuard::get_certain_verb(&s(&[
                "-n",
                "web",
                "--request-timeout=5s",
                "--match-server-version",
                "get",
                "pods"
            ])),
            Some("get")
        );
        assert_eq!(
            KubectlArgvGuard::get_certain_verb(&s(&["--", "explain", "pod"])),
            None
        );
        assert_eq!(
            KubectlArgvGuard::get_certain_verb(&s(&["-A", "explain", "pod"])),
            None
        );
        // Negative numbers allowed
        assert_eq!(
            KubectlArgvGuard::get_refusal_reason(&s(&["logs", "pod-1", "--tail", "-1"])),
            None
        );
    }

    #[test]
    fn policy_enforces_tiers_secrets_never_delete_pod_security_and_streaming() {
        // Read
        let r = KubectlPolicy::evaluate_args(&s(&["get", "pods", "-n", "prod"]));
        assert_eq!(r.tier, KubectlCommandTier::Read);
        assert_eq!(r.namespace.as_deref(), Some("prod"));

        // Secret blocked everywhere
        for cmd in [
            s(&["get", "secrets", "-n", "prod"]),
            s(&["get", "pods,secret", "-n", "prod"]),
            s(&["describe", "secret/db-creds", "-n", "prod"]),
            s(&["create", "secret", "generic", "x"]),
            s(&["set", "env", "deploy/api", "--from=secret/db", "-n", "prod"]),
        ] {
            assert_eq!(
                KubectlPolicy::evaluate_args(&cmd).tier,
                KubectlCommandTier::Denied
            );
        }

        // All 20 NEVER_DELETE_KINDS
        for &kind in NEVER_DELETE_KINDS {
            let res = KubectlPolicy::evaluate_args(&s(&["delete", kind, "x"]));
            assert_eq!(
                res.tier,
                KubectlCommandTier::Denied,
                "delete {kind} must be Denied"
            );
        }

        // All 24 POD_SECURITY_PATCH_KEYS
        for &key in POD_SECURITY_PATCH_KEYS {
            let patch = format!(r#"{{"spec":{{"{key}":true}}}}"#);
            let res = KubectlPolicy::evaluate_args(&s(&[
                "patch",
                "deploy/api",
                "-n",
                "prod",
                "-p",
                &patch,
            ]));
            assert_eq!(
                res.tier,
                KubectlCommandTier::Denied,
                "patch {key} must be Denied"
            );
        }
        // Non-JSON YAML patch denied
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&[
                "patch",
                "deploy/api",
                "-n",
                "prod",
                "-p",
                "spec:\n  replicas: 2"
            ]))
            .tier,
            KubectlCommandTier::Denied
        );
        // Valid safe JSON patch -> RiskyWrite
        let ok_patch = KubectlPolicy::evaluate_args(&s(&[
            "patch",
            "deploy/api",
            "-n",
            "prod",
            "-p",
            r#"{"spec":{"replicas":3}}"#,
        ]));
        assert_eq!(ok_patch.tier, KubectlCommandTier::RiskyWrite);
        assert!(!ok_patch.requires_human);

        // Node patch -> RiskyWrite + requires_human
        let node_patch = KubectlPolicy::evaluate_args(&s(&[
            "patch",
            "node/n1",
            "-p",
            r#"{"metadata":{"labels":{"a":"b"}}}"#,
        ]));
        assert_eq!(node_patch.tier, KubectlCommandTier::RiskyWrite);
        assert!(node_patch.requires_human);

        // SafeWrite cases
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&["rollout", "restart", "deploy/api", "-n", "prod"]))
                .tier,
            KubectlCommandTier::SafeWrite
        );
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&[
                "scale",
                "deploy/api",
                "--replicas=3",
                "-n",
                "prod"
            ]))
            .tier,
            KubectlCommandTier::SafeWrite
        );
        // Scale to 0 -> RiskyWrite
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&[
                "scale",
                "deploy/api",
                "--replicas=0",
                "-n",
                "prod"
            ]))
            .tier,
            KubectlCommandTier::RiskyWrite
        );
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&["delete", "pod", "api-1", "-n", "prod"])).tier,
            KubectlCommandTier::SafeWrite
        );
        // Protected namespace escalates SafeWrite -> RiskyWrite + requires_human
        let ks =
            KubectlPolicy::evaluate_args(&s(&["delete", "pod", "coredns-1", "-n", "kube-system"]));
        assert_eq!(ks.tier, KubectlCommandTier::RiskyWrite);
        assert!(ks.requires_human);
        assert_eq!(ks.protected_namespace.as_deref(), Some("kube-system"));

        // Streaming flags denied unless =false
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&["get", "pods", "-w"])).tier,
            KubectlCommandTier::Denied
        );
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&["logs", "pod-1", "--follow"])).tier,
            KubectlCommandTier::Denied
        );
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&["rollout", "status", "deploy/api", "--watch=false"]))
                .tier,
            KubectlCommandTier::Read
        );

        // 64-token cap
        let mut too_many = vec!["get".to_string()];
        too_many.extend((0..65).map(|i| format!("pod-{i}")));
        assert_eq!(
            KubectlPolicy::evaluate_args(&too_many).tier,
            KubectlCommandTier::Denied
        );
    }

    #[test]
    fn write_scope_protects_pod_namespace_enforces_allowlist_and_node_switch() {
        let write_ns = vec!["app".to_string(), "payments".to_string()];

        // Allowed write in "app"
        let cmd_app = KubectlPolicy::evaluate_args(&s(&["delete", "pod", "api-1", "-n", "app"]));
        assert!(KubectlWriteScope::get_refusal(&WriteScopeInput {
            command: &cmd_app,
            write_namespaces: &write_ns,
            pod_namespace: Some("oneuptime"),
            allow_node_operations: false,
            uses_credential: false,
        })
        .is_none());

        // Missing -n defaults to pod_namespace ("oneuptime") -> refused!
        let cmd_no_ns = KubectlPolicy::evaluate_args(&s(&["delete", "pod", "agent-1"]));
        let ref_pod = KubectlWriteScope::get_refusal(&WriteScopeInput {
            command: &cmd_no_ns,
            write_namespaces: &write_ns,
            pod_namespace: Some("oneuptime"),
            allow_node_operations: false,
            uses_credential: false,
        });
        assert_eq!(
            ref_pod.map(|r| r.code),
            Some(WriteScopeRefusalCode::PodNamespace)
        );

        // Write outside allowlist -> refused!
        let cmd_other = KubectlPolicy::evaluate_args(&s(&["delete", "pod", "x", "-n", "staging"]));
        let ref_out = KubectlWriteScope::get_refusal(&WriteScopeInput {
            command: &cmd_other,
            write_namespaces: &write_ns,
            pod_namespace: Some("oneuptime"),
            allow_node_operations: false,
            uses_credential: false,
        });
        assert_eq!(
            ref_out.map(|r| r.code),
            Some(WriteScopeRefusalCode::OutsideWriteNamespaces)
        );

        // Node operation refused when switch is off, allowed when on
        let cmd_cordon = KubectlPolicy::evaluate_args(&s(&["cordon", "node-1"]));
        assert_eq!(
            KubectlWriteScope::get_refusal(&WriteScopeInput {
                command: &cmd_cordon,
                write_namespaces: &write_ns,
                pod_namespace: Some("oneuptime"),
                allow_node_operations: false,
                uses_credential: false,
            })
            .map(|r| r.code),
            Some(WriteScopeRefusalCode::NodeOperations)
        );
        assert!(KubectlWriteScope::get_refusal(&WriteScopeInput {
            command: &cmd_cordon,
            write_namespaces: &write_ns,
            pod_namespace: Some("oneuptime"),
            allow_node_operations: true,
            uses_credential: false,
        })
        .is_none());

        // Reads are never restricted
        let cmd_read = KubectlPolicy::evaluate_args(&s(&["get", "pods", "-n", "oneuptime"]));
        assert!(KubectlWriteScope::get_refusal(&WriteScopeInput {
            command: &cmd_read,
            write_namespaces: &write_ns,
            pod_namespace: Some("oneuptime"),
            allow_node_operations: false,
            uses_credential: false,
        })
        .is_none());
    }

    #[test]
    fn comprehensive_argv_guard_parser_patch_policy_and_write_scope_edge_cases() {
        // Pre-verb flag handling and `--` sentinel in get_certain_verb
        assert_eq!(
            KubectlArgvGuard::get_certain_verb(&s(&[
                "--namespace",
                "prod",
                "--request-timeout=5s",
                "--match-server-version",
                "get",
                "pods",
            ])),
            Some("get")
        );
        assert_eq!(
            KubectlArgvGuard::get_certain_verb(&s(&["-nprod", "logs", "p1"])),
            Some("logs")
        );
        assert_eq!(
            KubectlArgvGuard::get_certain_verb(&s(&["-n=prod", "describe", "pod", "p1"])),
            Some("describe")
        );
        assert_eq!(
            KubectlArgvGuard::get_certain_verb(&s(&["--", "get", "pods"])),
            None
        );
        assert_eq!(
            KubectlArgvGuard::get_certain_verb(&s(&["--all-namespaces", "get", "pods"])),
            None
        );
        assert_eq!(
            KubectlArgvGuard::get_certain_verb(&s(&["-A", "get", "pods"])),
            None
        );
        // Unknown short cluster & value-taking short cluster
        assert!(KubectlArgvGuard::get_refusal_reason(&s(&[
            "get",
            "pods",
            "-o=custom-columns-file=foo.txt"
        ]))
        .is_some());
        assert!(KubectlArgvGuard::get_refusal_reason(&s(&[
            "get",
            "pods",
            "-ocustom-columns-file=foo.txt"
        ]))
        .is_some());
        assert!(KubectlArgvGuard::get_refusal_reason(&s(&[
            "get",
            "pods",
            "-o",
            "go-template-file=foo.tmpl"
        ]))
        .is_some());
        assert!(KubectlArgvGuard::get_refusal_reason(&s(&[
            "explain",
            "pods",
            "--recursive=invalid"
        ]))
        .is_some());
        assert!(KubectlArgvGuard::get_refusal_reason(&s(&[
            "explain",
            "pods",
            "--recursive=false"
        ]))
        .is_none());
        assert!(KubectlArgvGuard::get_refusal_reason(&s(&[
            "patch",
            "deploy/web",
            "-p",
            "{\"spec\":{\"replicas\":2}}"
        ]))
        .is_none());
        assert!(KubectlArgvGuard::get_refusal_reason(&s(&[
            "get",
            "pods",
            "--",
            "--kubeconfig=/etc/shadow"
        ]))
        .is_some());
        assert!(
            KubectlArgvGuard::get_refusal_reason(&s(&["logs", "pod-1", "-n", "prod", "-p"]))
                .is_none()
        );
        assert!(
            KubectlArgvGuard::get_refusal_reason(&s(&["get", "pods", "-lapp=web", "-nprod"]))
                .is_none()
        );

        // Custom group borrowing builtin detection
        assert!(!is_custom_group_borrowing_builtin("pods"));
        assert!(!is_custom_group_borrowing_builtin("pods.v1."));
        assert!(!is_custom_group_borrowing_builtin("deployments.apps"));
        assert!(is_custom_group_borrowing_builtin("pods.evil.io"));
        assert!(is_custom_group_borrowing_builtin("deployments.v1.evil.io"));
        assert!(!is_custom_group_borrowing_builtin(
            "storageclasses.storage.k8s.io"
        ));
        assert!(is_custom_group_borrowing_builtin("storageclasses.evil.io"));
        assert!(!is_custom_group_borrowing_builtin(
            "crds.apiextensions.k8s.io"
        ));
        assert!(!is_custom_group_borrowing_builtin(
            "roles.rbac.authorization.k8s.io"
        ));
        assert!(!is_custom_group_borrowing_builtin("widgets.custom.io"));
        assert!(!is_custom_group_borrowing_builtin("jobs.batch"));

        // Display rendering for empty & quoted tokens
        let rendered = render_display_command(&s(&["get", "", "a b", "it's"]));
        assert!(rendered.contains("''"));
        assert!(rendered.contains("'a b'"));
        assert!(rendered.contains("'it'\\''s'"));

        // Parser edge cases
        assert!(parse_kubectl_argv(&[]).is_err());
        assert!(parse_kubectl_argv(&vec!["x".to_string(); MAX_KUBECTL_TOKENS + 1]).is_err());
        assert!(parse_kubectl_argv(&s(&["--all-namespaces", "get", "pods"])).is_err());
        assert!(parse_kubectl_argv(&s(&["-A", "get", "pods"])).is_err());
        assert!(parse_kubectl_argv(&s(&["get", "--bogus-flag"])).is_err());
        assert!(parse_kubectl_argv(&s(&["get", "-Z"])).is_err());
        assert!(parse_kubectl_argv(&s(&["get", "--namespace"])).is_err());
        assert!(parse_kubectl_argv(&s(&["get", "-n"])).is_err());
        assert!(parse_kubectl_argv(&s(&["get", "-n", "a", "-n", "b"])).is_err());
        assert!(parse_kubectl_argv(&s(&["get", "pods", "--watch=false"])).is_ok());
        assert!(parse_kubectl_argv(&s(&["get", "pods", "-n=prod", "--", "-1"])).is_ok());
        assert!(parse_kubectl_argv(&s(&["logs", "pod-1", "-p", "--tail=50"])).is_ok());
        assert!(parse_kubectl_argv(&s(&["top", "pods", "--containers"])).is_ok());
        assert!(parse_kubectl_argv(&s(&["explain", "pods", "--recursive"])).is_ok());
        assert!(parse_kubectl_argv(&s(&["get", "pods", "-Ap"])).is_err());
        assert!(parse_kubectl_argv(&s(&["get", "pods", "-A", "-l", "app=x"])).is_ok());
        assert!(parse_kubectl_argv(&s(&["get", "pods", "-nprod"])).is_ok());
        assert!(parse_kubectl_argv(&s(&["get", "pods", "-o", "go-template-file=a"])).is_err());

        // Patch body checks: invalid JSON, JSON patch array, strategic directives, PSA, AppArmor, RBAC
        assert!(find_patch_body_problem("not-json").is_some());
        assert!(find_patch_body_problem(
            r#"[{"op":"replace","path":"/spec/template/spec/containers/0","value":{}}]"#
        )
        .is_some());
        assert!(find_patch_body_problem(
            r#"[{"op":"add","path":"/spec/template/spec/hostNetwork","value":true}]"#
        )
        .is_some());
        assert!(find_patch_body_problem(
            r#"[{"op":"add","path":"/metadata/annotations/a~1b~0c","value":{"privileged":true}}]"#
        )
        .is_some());
        assert!(
            find_patch_body_problem(r#"[{"op":"replace","path":"/spec/replicas","value":3}]"#)
                .is_none()
        );
        assert!(find_patch_body_problem(r#"{"$patch":"delete"}"#).is_some());
        assert!(find_patch_body_problem(
            r#"{"metadata":{"labels":{"pod-security.kubernetes.io/enforce":"privileged"}}}"#
        )
        .is_some());
        assert!(find_patch_body_problem(
            r#"{"metadata":{"annotations":{"container.apparmor.security.beta.kubernetes.io/app":"unconfined"}}}"#
        )
        .is_some());
        assert!(find_patch_body_problem(
            r#"{"metadata":{"labels":{"rbac.authorization.k8s.io/aggregate-to-admin":"true"}}}"#
        )
        .is_some());
        assert!(find_patch_body_problem(
            r#"{"spec":{"containers":[{"name":"app","securityContext":{"privileged":true}}]}}"#
        )
        .is_some());

        // Policy: leading kubectl, uppercase verb, no verb, read verbs with subcommand
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&["kubectl", "auth", "can-i", "get", "pods"])).tier,
            KubectlCommandTier::Read
        );
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&["cluster-info", "dump"])).tier,
            KubectlCommandTier::Read
        );
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&["GET", "pods"])).tier,
            KubectlCommandTier::Denied
        );
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&["-n", "prod"])).tier,
            KubectlCommandTier::Denied
        );
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&["exec", "pod-1", "--", "sh"])).tier,
            KubectlCommandTier::Denied
        );

        // Policy: rollout status/history/restart/unknown, resource categories, RBAC kinds, namespace targets
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&["rollout", "status", "deploy/web", "-n", "app"]))
                .tier,
            KubectlCommandTier::Read
        );
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&["rollout", "restart", "deploy/web", "-n", "app"]))
                .tier,
            KubectlCommandTier::SafeWrite
        );
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&["rollout", "bogus", "deploy/web"])).tier,
            KubectlCommandTier::Denied
        );
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&["delete", "all", "foo", "-n", "app"])).tier,
            KubectlCommandTier::Denied
        );
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&["label", "clusterrole", "cr1", "a=b"])).tier,
            KubectlCommandTier::Denied
        );
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&["label", "namespace", "-l", "a=b", "x=y"])).tier,
            KubectlCommandTier::Denied
        );
        let ns_prot = KubectlPolicy::evaluate_args(&s(&["label", "ns/kube-system", "env=x"]));
        assert_eq!(ns_prot.protected_namespace.as_deref(), Some("kube-system"));
        assert!(ns_prot.requires_human);

        // Policy: scale >0 vs 0, drain/taint, patch missing -p & Node patch, label/annotate reserved & PSA & RBAC
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&["scale", "deploy/web", "--replicas=3", "-n", "app"]))
                .tier,
            KubectlCommandTier::SafeWrite
        );
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&["scale", "deploy/web", "--replicas=0", "-n", "app"]))
                .tier,
            KubectlCommandTier::RiskyWrite
        );
        assert!(KubectlPolicy::evaluate_args(&s(&["drain", "node-1"])).requires_human);
        assert!(
            KubectlPolicy::evaluate_args(&s(&["taint", "nodes", "node-1", "k=v:NoSchedule"]))
                .requires_human
        );
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&["patch", "deploy/web", "-n", "app"])).tier,
            KubectlCommandTier::Denied
        );
        let node_patch = KubectlPolicy::evaluate_args(&s(&[
            "patch",
            "node/node-1",
            "-p",
            "{\"spec\":{\"unschedulable\":true}}",
        ]));
        assert_eq!(node_patch.tier, KubectlCommandTier::RiskyWrite);
        assert!(node_patch.requires_human);
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&["label", "pod/p1", "team=core", "-n", "app"])).tier,
            KubectlCommandTier::SafeWrite
        );
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&[
                "label",
                "pod/p1",
                "kubernetes.io/role=x",
                "-n",
                "app"
            ]))
            .tier,
            KubectlCommandTier::RiskyWrite
        );
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&[
                "label",
                "pod/p1",
                "pod-security.kubernetes.io/enforce=baseline",
                "-n",
                "app"
            ]))
            .tier,
            KubectlCommandTier::Denied
        );
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&[
                "label",
                "pod/p1",
                "rbac.authorization.k8s.io/aggregate-to-edit=true",
                "-n",
                "app"
            ]))
            .tier,
            KubectlCommandTier::Denied
        );

        // Policy: set & create subcommands
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&["set", "serviceaccount", "deploy/web", "sa1"])).tier,
            KubectlCommandTier::Denied
        );
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&[
                "set",
                "env",
                "deploy/web",
                "--from=secret/db",
                "-n",
                "app"
            ]))
            .tier,
            KubectlCommandTier::Denied
        );
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&[
                "set", "selector", "service", "web", "app=web", "-n", "app"
            ]))
            .tier,
            KubectlCommandTier::RiskyWrite
        );
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&["create", "secret", "generic", "s1"])).tier,
            KubectlCommandTier::Denied
        );
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&[
                "create",
                "job",
                "manual-1",
                "--from=cronjob/nightly",
                "-n",
                "app"
            ]))
            .tier,
            KubectlCommandTier::RiskyWrite
        );
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&[
                "create",
                "job",
                "bad-1",
                "--image=busybox",
                "-n",
                "app"
            ]))
            .tier,
            KubectlCommandTier::Denied
        );
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&["create", "configmap", "cm1", "-n", "app"])).tier,
            KubectlCommandTier::RiskyWrite
        );
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&["create", "bogus", "x"])).tier,
            KubectlCommandTier::Denied
        );
        assert_eq!(
            KubectlPolicy::evaluate_args(&s(&["delete", "pod", "p1", "-n", "kube-system"])).tier,
            KubectlCommandTier::RiskyWrite
        );

        // KubectlWriteScope edge cases
        let write_ns = vec!["app".to_string()];
        // Unparseable argv -> Uncertain
        let bogus_cmd = KubectlPolicyResult {
            tier: KubectlCommandTier::SafeWrite,
            reason: String::new(),
            args: Vec::new(),
            verb: String::new(),
            display_command: String::new(),
            namespace: None,
            protected_namespace: None,
            requires_human: false,
        };
        assert_eq!(
            KubectlWriteScope::get_refusal(&WriteScopeInput {
                command: &bogus_cmd,
                write_namespaces: &write_ns,
                pod_namespace: Some("oneuptime"),
                allow_node_operations: false,
                uses_credential: false,
            })
            .map(|r| r.code),
            Some(WriteScopeRefusalCode::Uncertain)
        );
        // create namespace / priorityclass / configmap
        let cr_ns = KubectlPolicy::evaluate_args(&s(&["create", "namespace", "oneuptime"]));
        assert_eq!(
            KubectlWriteScope::get_refusal(&WriteScopeInput {
                command: &cr_ns,
                write_namespaces: &[],
                pod_namespace: Some("oneuptime"),
                allow_node_operations: false,
                uses_credential: false,
            })
            .map(|r| r.code),
            Some(WriteScopeRefusalCode::PodNamespace)
        );
        let cr_pc = KubectlPolicy::evaluate_args(&s(&["create", "priorityclass", "high"]));
        assert_eq!(
            KubectlWriteScope::get_refusal(&WriteScopeInput {
                command: &cr_pc,
                write_namespaces: &write_ns,
                pod_namespace: Some("oneuptime"),
                allow_node_operations: false,
                uses_credential: false,
            })
            .map(|r| r.code),
            Some(WriteScopeRefusalCode::OutsideWriteNamespaces)
        );
        let cr_cm = KubectlPolicy::evaluate_args(&s(&["create", "configmap", "c1", "-n", "app"]));
        assert!(KubectlWriteScope::get_refusal(&WriteScopeInput {
            command: &cr_cm,
            write_namespaces: &write_ns,
            pod_namespace: Some("oneuptime"),
            allow_node_operations: false,
            uses_credential: false,
        })
        .is_none());
        // Cluster-scoped non-node write rejected when write_namespaces restricted
        let sc_label = KubectlPolicy::evaluate_args(&s(&["label", "sc/fast", "a=b"]));
        assert_eq!(
            KubectlWriteScope::get_refusal(&WriteScopeInput {
                command: &sc_label,
                write_namespaces: &write_ns,
                pod_namespace: Some("oneuptime"),
                allow_node_operations: false,
                uses_credential: false,
            })
            .map(|r| r.code),
            Some(WriteScopeRefusalCode::OutsideWriteNamespaces)
        );
        // All-namespaces (-A) write rejected
        let all_ns_del = KubectlPolicy::evaluate_args(&s(&["delete", "pods", "-A", "-l", "a=b"]));
        assert_eq!(
            KubectlWriteScope::get_refusal(&WriteScopeInput {
                command: &all_ns_del,
                write_namespaces: &[],
                pod_namespace: Some("oneuptime"),
                allow_node_operations: false,
                uses_credential: false,
            })
            .map(|r| r.code),
            Some(WriteScopeRefusalCode::OutsideWriteNamespaces)
        );
        // uses_credential defaults to "default", pod_namespace=None requires -n when restricted
        let no_ns_pod = KubectlPolicy::evaluate_args(&s(&["delete", "pod", "p1"]));
        assert_eq!(
            KubectlWriteScope::get_refusal(&WriteScopeInput {
                command: &no_ns_pod,
                write_namespaces: &write_ns,
                pod_namespace: Some("oneuptime"),
                allow_node_operations: false,
                uses_credential: true,
            })
            .map(|r| r.code),
            Some(WriteScopeRefusalCode::OutsideWriteNamespaces)
        );
        assert_eq!(
            KubectlWriteScope::get_refusal(&WriteScopeInput {
                command: &no_ns_pod,
                write_namespaces: &write_ns,
                pod_namespace: None,
                allow_node_operations: false,
                uses_credential: false,
            })
            .map(|r| r.code),
            Some(WriteScopeRefusalCode::OutsideWriteNamespaces)
        );
        assert!(KubectlWriteScope::get_refusal(&WriteScopeInput {
            command: &no_ns_pod,
            write_namespaces: &[],
            pod_namespace: None,
            allow_node_operations: false,
            uses_credential: false,
        })
        .is_none());
        // Namespace object write allowed for allowed namespace, denied for pod_namespace
        let ns_lbl_ok = KubectlPolicy::evaluate_args(&s(&["label", "ns/app", "team=core"]));
        assert!(KubectlWriteScope::get_refusal(&WriteScopeInput {
            command: &ns_lbl_ok,
            write_namespaces: &write_ns,
            pod_namespace: Some("oneuptime"),
            allow_node_operations: false,
            uses_credential: false,
        })
        .is_none());
        let ns_lbl_self = KubectlPolicy::evaluate_args(&s(&["label", "ns/oneuptime", "team=core"]));
        assert_eq!(
            KubectlWriteScope::get_refusal(&WriteScopeInput {
                command: &ns_lbl_self,
                write_namespaces: &[],
                pod_namespace: Some("oneuptime"),
                allow_node_operations: false,
                uses_credential: false,
            })
            .map(|r| r.code),
            Some(WriteScopeRefusalCode::PodNamespace)
        );
    }

    /// Evaluates `args` and runs the result through the write scope.
    fn scope_refusal(
        args: &[&str],
        write_namespaces: &[String],
        pod_namespace: Option<&str>,
        allow_node_operations: bool,
    ) -> Option<KubectlWriteScopeRefusal> {
        let command = KubectlPolicy::evaluate_args(&s(args));
        KubectlWriteScope::get_refusal(&WriteScopeInput {
            command: &command,
            write_namespaces,
            pod_namespace,
            allow_node_operations,
            uses_credential: false,
        })
    }

    #[test]
    fn argv_guard_lets_inline_output_formats_and_bool_short_flag_values_through() {
        let cases: [&[&str]; 4] = [
            &["get", "pods", "-o", "json"],
            &["get", "pods", "--output", "yaml"],
            &["get", "pods", "--output=wide"],
            // `=false` is -A's value, so its letters are never walked as more short flags.
            &["get", "pods", "-A=false"],
        ];
        for args in cases {
            assert_eq!(
                KubectlArgvGuard::get_refusal_reason(&s(args)),
                None,
                "{args:?}"
            );
        }
    }

    #[test]
    fn tier_labels_match_their_variant_names() {
        assert_eq!(KubectlCommandTier::Read.as_str(), "Read");
        assert_eq!(KubectlCommandTier::SafeWrite.as_str(), "SafeWrite");
        assert_eq!(KubectlCommandTier::RiskyWrite.as_str(), "RiskyWrite");
        assert_eq!(KubectlCommandTier::Denied.as_str(), "Denied");
    }

    #[test]
    fn policy_reads_spaced_flag_values_and_lets_the_guard_refuse_first() {
        let scale = KubectlPolicy::evaluate_args(&s(&[
            "scale",
            "deployment/api",
            "--replicas",
            "3",
            "-n",
            "web",
        ]));
        assert_eq!(scale.tier, KubectlCommandTier::SafeWrite);
        assert_eq!(scale.namespace.as_deref(), Some("web"));

        let json_out = KubectlPolicy::evaluate_args(&s(&["get", "pods", "-o", "json"]));
        assert_eq!(json_out.tier, KubectlCommandTier::Read);

        let kubeconfig =
            KubectlPolicy::evaluate_args(&s(&["get", "pods", "--kubeconfig=/root/.kube/config"]));
        assert_eq!(kubeconfig.tier, KubectlCommandTier::Denied);
        assert!(
            kubeconfig
                .reason
                .contains("--kubeconfig flag is not allowed"),
            "{}",
            kubeconfig.reason
        );
        let overrides = KubectlPolicy::evaluate_args(&s(&[
            "create",
            "job",
            "j1",
            "--from=cronjob/nightly",
            "--overrides={}",
        ]));
        assert_eq!(overrides.tier, KubectlCommandTier::Denied);
        assert!(
            overrides.reason.contains("--overrides flag is not allowed"),
            "{}",
            overrides.reason
        );
    }

    #[test]
    fn patch_bodies_without_restricted_keys_pass() {
        let json_patch = r#"[{"op":"replace","path":"/spec/replicas","value":3}]"#;
        assert_eq!(find_patch_body_problem(json_patch), None);
        // Ops without a value, or without a path, only have their other half checked.
        assert_eq!(
            find_patch_body_problem(
                r#"[{"op":"remove","path":"/metadata/labels/team"},{"value":{"team":"core"}}]"#
            ),
            None
        );
        assert_eq!(
            find_patch_body_problem(r#"[{"value":{"securityContext":{"privileged":true}}}]"#),
            Some(
                "patch body touches restricted pod security field \"securityContext\"".to_string()
            )
        );
        assert_eq!(
            find_patch_body_problem(
                r#"{"metadata":{"labels":{"team":"core"}},"spec":{"ports":[{"port":80},"metrics"]}}"#
            ),
            None
        );
        let patch = KubectlPolicy::evaluate_args(&s(&[
            "patch",
            "deploy/api",
            "-n",
            "web",
            "--type=json",
            "-p",
            json_patch,
        ]));
        assert_eq!(patch.tier, KubectlCommandTier::RiskyWrite);
        assert!(!patch.requires_human);
    }

    #[test]
    fn policy_tiers_selector_deletes_unnamed_rollouts_labels_and_other_writes() {
        let tier = |args: &[&str]| KubectlPolicy::evaluate_args(&s(args)).tier;
        // No object named at all: a selector delete is never "safe".
        assert_eq!(
            tier(&["delete", "-l", "app=web", "-n", "web"]),
            KubectlCommandTier::RiskyWrite
        );
        // `deployment/` names no workload.
        assert_eq!(
            tier(&["rollout", "restart", "deployment/", "-n", "web"]),
            KubectlCommandTier::RiskyWrite
        );
        assert_eq!(
            tier(&["cordon", "node-a", "node-b"]),
            KubectlCommandTier::RiskyWrite
        );
        // Removing a plain label (`key-`) or setting a non-reserved domain key stays safe.
        assert_eq!(
            tier(&["label", "pod", "web-1", "team-", "-n", "web"]),
            KubectlCommandTier::SafeWrite
        );
        assert_eq!(
            tier(&["label", "pod", "web-1", "example.com/team=a", "-n", "web"]),
            KubectlCommandTier::SafeWrite
        );
        let psa = KubectlPolicy::evaluate_args(&s(&[
            "label",
            "ns/web",
            "pod-security.kubernetes.io/enforce-",
        ]));
        assert_eq!(psa.tier, KubectlCommandTier::Denied);
        assert_eq!(
            psa.reason,
            "Pod Security Admission labels cannot be modified"
        );
        let expose = KubectlPolicy::evaluate_args(&s(&[
            "expose",
            "deployment",
            "api",
            "--port=80",
            "-n",
            "web",
        ]));
        assert_eq!(expose.tier, KubectlCommandTier::RiskyWrite);
        assert_eq!(expose.reason, "kubectl expose changes cluster state");
    }

    #[test]
    fn write_scope_handles_overrides_mixed_node_writes_and_namespace_edge_cases() {
        let app = vec!["app".to_string()];
        // A hand-built command carrying --overrides cannot be scoped.
        let overrides = KubectlPolicyResult {
            tier: KubectlCommandTier::RiskyWrite,
            reason: String::new(),
            args: s(&["create", "job", "j1", "--from=cronjob/c1", "--overrides={}"]),
            verb: "create job".to_string(),
            display_command: String::new(),
            namespace: None,
            protected_namespace: None,
            requires_human: false,
        };
        let refusal = KubectlWriteScope::get_refusal(&WriteScopeInput {
            command: &overrides,
            write_namespaces: &app,
            pod_namespace: Some("oneuptime"),
            allow_node_operations: false,
            uses_credential: false,
        });
        assert_eq!(
            refusal.map(|r| (r.code, r.reason)),
            Some((
                WriteScopeRefusalCode::Uncertain,
                "--overrides / --override-type makes the write target unreadable".to_string()
            ))
        );

        // With node operations on, a node-only write needs no namespace...
        assert_eq!(
            scope_refusal(
                &["label", "node/n1", "team=x"],
                &app,
                Some("oneuptime"),
                true
            ),
            None
        );
        // ...but a pod in the same command is still judged by its namespace.
        assert_eq!(
            scope_refusal(
                &["label", "node/n1", "pod/p1", "team=x", "-n", "app"],
                &app,
                Some("oneuptime"),
                true
            ),
            None
        );
        assert_eq!(
            scope_refusal(
                &["label", "node/n1", "pod/p1", "team=x", "-n", "oneuptime"],
                &app,
                Some("oneuptime"),
                true
            )
            .map(|r| r.code),
            Some(WriteScopeRefusalCode::PodNamespace)
        );

        // No pod namespace known: only the allowlist applies.
        assert_eq!(
            scope_refusal(&["delete", "pod", "p1", "-n", "staging"], &app, None, false)
                .map(|r| r.code),
            Some(WriteScopeRefusalCode::OutsideWriteNamespaces)
        );
        // Creating an allowed namespace is fine; a nameless create has nothing to scope.
        assert_eq!(
            scope_refusal(
                &["create", "namespace", "app"],
                &app,
                Some("oneuptime"),
                false
            ),
            None
        );
        assert_eq!(
            scope_refusal(&["create", "namespace"], &app, Some("oneuptime"), false),
            None
        );
        // A Namespace write that names no namespace is uncertain.
        assert_eq!(
            scope_refusal(
                &["label", "namespace", "team=x"],
                &[],
                Some("oneuptime"),
                false
            )
            .map(|r| (r.code, r.reason)),
            Some((
                WriteScopeRefusalCode::Uncertain,
                "namespace write does not name a namespace".to_string()
            ))
        );
        // A selector-only write is namespaced: it lands in -n.
        assert_eq!(
            scope_refusal(
                &["delete", "-l", "app=web", "-n", "oneuptime"],
                &[],
                Some("oneuptime"),
                false
            )
            .map(|r| r.code),
            Some(WriteScopeRefusalCode::PodNamespace)
        );
        // An explicit `=false` turns --all-namespaces / -A back off.
        assert_eq!(
            scope_refusal(
                &["delete", "pod", "p1", "--all-namespaces=false", "-n", "app"],
                &app,
                Some("oneuptime"),
                false
            ),
            None
        );
        assert_eq!(
            scope_refusal(
                &["delete", "pod", "p1", "-A=false", "-n", "app"],
                &app,
                Some("oneuptime"),
                false
            ),
            None
        );
    }
}
