//! Whether OneUptime AI may run a kubectl argv, and with whose approval, as
//! Node's `KubectlPolicy.evaluateArgs`
//! (`packages/Common/Utils/AiRemediation/KubectlPolicy.ts`) decides it: the
//! argv split into words and flags the way kubectl's flag parser splits it,
//! then judged by Node's tables, to a tier (Read, SafeWrite, RiskyWrite or
//! Denied) and Node's reason. The Runner refuses a Denied argv before it runs
//! kubectl, as Node's `KubectlExecutor` does, and the write scope
//! (`kubectl_write_scope`) judges where the rest may land.
//!
//! Every table below is Node's, entry for entry and in Node's order (the
//! first match decides which reason is given).

mod evaluate;
mod parsing;

pub use evaluate::*;
pub use parsing::*;

/// Node's `KubectlCommandTier`: how far OneUptime AI may run a kubectl
/// command without a human.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KubectlCommandTier {
    /// Only reads the cluster.
    Read,
    /// A bounded, reversible write OneUptime AI may make on its own.
    SafeWrite,
    /// A write a human approves.
    RiskyWrite,
    /// Never runs.
    Denied,
}

impl KubectlCommandTier {
    /// The tier's name, as Node prints it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "Read",
            Self::SafeWrite => "SafeWrite",
            Self::RiskyWrite => "RiskyWrite",
            Self::Denied => "Denied",
        }
    }
}

/// Node's `KubectlPolicyResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KubectlPolicyResult {
    pub tier: KubectlCommandTier,
    /// Why, in Node's words.
    pub reason: String,
    pub args: Vec<String>,
    /// The verb, with its subcommand or object kinds where Node names them
    /// ("rollout restart", "delete pod").
    pub verb: String,
    /// The argv as a shell would read it, after "kubectl".
    pub display_command: String,
    /// The namespace the argv sets, as written (not on a denial).
    pub namespace: Option<String>,
    /// The protected namespace a write changes.
    pub protected_namespace: Option<String>,
    /// A write a human must always approve, whatever the mode.
    pub requires_human: bool,
}

pub(super) const MAX_TOKENS: usize = 64;
pub(crate) const NO_VERB_MESSAGE: &str = "The command names no kubectl verb.";

/// Node's `FlagArity`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FlagArity {
    Boolean,
    Value,
    OptionalValue,
}

pub(super) const VERB_FLAG_OVERRIDES: &[(&str, &str, FlagArity)] = &[
    ("logs", "p", FlagArity::Boolean),
    ("logs", "prefix", FlagArity::Boolean),
    ("top", "containers", FlagArity::Boolean),
    ("explain", "recursive", FlagArity::Boolean),
];

/// Flags kubectl reads before the command is found.
pub(super) const GLOBAL_FLAGS: &[&str] =
    &["n", "namespace", "request-timeout", "match-server-version"];

pub(crate) const SUBCOMMAND_VERBS: &[&str] =
    &["rollout", "set", "create", "auth", "cluster-info", "top"];

/// The verbs whose subcommand has to be written out for the command to run at
/// all (`SUBCOMMAND_REQUIRED_VERBS`).
pub(crate) const SUBCOMMAND_REQUIRED_VERBS: &[&str] = &["rollout", "set", "create"];

pub(super) const STREAMING_FLAGS: &[&str] = &["w", "watch", "watch-only", "follow"];

pub(super) const OBJECT_OVERRIDE_FLAGS: &[&str] = &["overrides", "override-type"];

pub(super) const CREDENTIAL_KINDS: &[&str] = &["secret"];

pub(super) const SAFE_DELETE_KINDS: &[&str] = &["pod"];

pub(super) const ALWAYS_HUMAN_VERB_REASONS: &[(&str, &str)] = &[
    (
        "drain",
        "kubectl drain evicts every pod on the node, in every namespace (kube-system and the OneUptime agent's own included), so a human always approves it",
    ),
    (
        "taint",
        "kubectl taint decides which pods a node keeps, in every namespace (kube-system and the OneUptime agent's own included; a NoExecute taint evicts the rest at once), so a human always approves it",
    ),
];

pub(super) const NODE_PATCH_ALWAYS_HUMAN_REASON: &str = "kubectl patch of a Node can set, replace or clear its taints, which decide which pods the node keeps, in every namespace (kube-system and the OneUptime agent's own included; a NoExecute taint evicts the rest at once), so a human always approves it, whatever the patch body says (kubectl cordon and uncordon change scheduling on one node without one)";

pub(super) const POD_SECURITY_KEY_DOMAIN: &str = "pod-security.kubernetes.io";
pub(super) const APPARMOR_ANNOTATION_KEY_DOMAIN: &str = "apparmor.security.beta.kubernetes.io";
pub(super) const RBAC_AGGREGATION_KEY_PREFIX: &str = "rbac.authorization.k8s.io/aggregate-to-";

/// Namespaces OneUptime AI never changes without a human
/// (`PROTECTED_KUBERNETES_NAMESPACES`).
pub(super) const PROTECTED_KUBERNETES_NAMESPACES: &[&str] =
    &["kube-system", "kube-public", "kube-node-lease"];

pub(super) const MAX_PATCH_BODY_DEPTH: usize = 64;

pub(super) const HOST_FIELD_HANDLER_KEYS: &[&str] = &["httpget", "tcpsocket"];

pub(super) const POD_SPEC_REPLACEMENT_DROPS: &str = "it replaces or removes a pod spec, a container or what holds them, and so drops the securityContext, serviceAccountName, command, args, volumes, volumeMounts and Secret references under it without naming any of them";

pub(super) const POD_SPEC_REPLACEMENT_INSTEAD: &str = "patch the field itself (such as one container's image or resources, named in a strategic-merge patch, or /spec/template/spec/containers/0/image in a JSON patch), or use set image / set env / set resources";

/// Every flag OneUptime AI may use, and whether it takes a value.
pub(super) const KNOWN_FLAGS: &[(&str, FlagArity)] = &[
    ("n", FlagArity::Value),
    ("namespace", FlagArity::Value),
    ("request-timeout", FlagArity::Value),
    ("match-server-version", FlagArity::Boolean),
    ("o", FlagArity::Value),
    ("output", FlagArity::Value),
    ("allow-missing-template-keys", FlagArity::Boolean),
    ("show-labels", FlagArity::Boolean),
    ("show-kind", FlagArity::Boolean),
    ("show-managed-fields", FlagArity::Boolean),
    ("no-headers", FlagArity::Boolean),
    ("server-print", FlagArity::Boolean),
    ("ignore-not-found", FlagArity::Boolean),
    ("output-watch-events", FlagArity::Boolean),
    ("L", FlagArity::Value),
    ("label-columns", FlagArity::Value),
    ("sort-by", FlagArity::Value),
    ("chunk-size", FlagArity::Value),
    ("subresource", FlagArity::Value),
    ("A", FlagArity::Boolean),
    ("all-namespaces", FlagArity::Boolean),
    ("all", FlagArity::Boolean),
    ("l", FlagArity::Value),
    ("selector", FlagArity::Value),
    ("labels", FlagArity::Value),
    ("field-selector", FlagArity::Value),
    ("w", FlagArity::Boolean),
    ("watch", FlagArity::Boolean),
    ("watch-only", FlagArity::Boolean),
    ("follow", FlagArity::Boolean),
    ("c", FlagArity::Value),
    ("container", FlagArity::Value),
    ("since", FlagArity::Value),
    ("since-time", FlagArity::Value),
    ("tail", FlagArity::Value),
    ("limit-bytes", FlagArity::Value),
    ("max-log-requests", FlagArity::Value),
    ("pod-running-timeout", FlagArity::Value),
    ("previous", FlagArity::Boolean),
    ("timestamps", FlagArity::Boolean),
    ("all-containers", FlagArity::Boolean),
    ("all-pods", FlagArity::Boolean),
    ("ignore-errors", FlagArity::Boolean),
    ("insecure-skip-tls-verify-backend", FlagArity::Boolean),
    ("p", FlagArity::Value),
    ("patch", FlagArity::Value),
    ("prefix", FlagArity::Value),
    ("containers", FlagArity::Value),
    ("show-events", FlagArity::Boolean),
    ("sum", FlagArity::Boolean),
    ("use-protocol-buffers", FlagArity::Boolean),
    ("show-capacity", FlagArity::Boolean),
    ("for", FlagArity::Value),
    ("types", FlagArity::Value),
    ("api-group", FlagArity::Value),
    ("categories", FlagArity::Value),
    ("verbs", FlagArity::Value),
    ("cached", FlagArity::Boolean),
    ("namespaced", FlagArity::Boolean),
    ("client", FlagArity::Boolean),
    ("api-version", FlagArity::Value),
    ("list", FlagArity::Boolean),
    ("q", FlagArity::Boolean),
    ("quiet", FlagArity::Boolean),
    ("revision", FlagArity::Value),
    ("to-revision", FlagArity::Value),
    ("timeout", FlagArity::Value),
    ("field-manager", FlagArity::Value),
    ("replicas", FlagArity::Value),
    ("r", FlagArity::Value),
    ("current-replicas", FlagArity::Value),
    ("resource-version", FlagArity::Value),
    ("grace-period", FlagArity::Value),
    ("pod-selector", FlagArity::Value),
    ("skip-wait-for-delete-timeout", FlagArity::Value),
    ("force", FlagArity::Boolean),
    ("now", FlagArity::Boolean),
    ("wait", FlagArity::Boolean),
    ("ignore-daemonsets", FlagArity::Boolean),
    ("delete-emptydir-data", FlagArity::Boolean),
    ("delete-local-data", FlagArity::Boolean),
    ("disable-eviction", FlagArity::Boolean),
    ("overwrite", FlagArity::Boolean),
    ("local", FlagArity::Boolean),
    ("record", FlagArity::Boolean),
    ("save-config", FlagArity::Boolean),
    ("cascade", FlagArity::OptionalValue),
    ("dry-run", FlagArity::OptionalValue),
    ("validate", FlagArity::OptionalValue),
    ("type", FlagArity::Value),
    ("image", FlagArity::Value),
    ("env", FlagArity::Value),
    ("e", FlagArity::Value),
    ("from", FlagArity::Value),
    ("keys", FlagArity::Value),
    ("limits", FlagArity::Value),
    ("requests", FlagArity::Value),
    ("restart", FlagArity::Value),
    ("schedule", FlagArity::Value),
    ("port", FlagArity::Value),
    ("target-port", FlagArity::Value),
    ("protocol", FlagArity::Value),
    ("name", FlagArity::Value),
    ("external-ip", FlagArity::Value),
    ("cluster-ip", FlagArity::Value),
    ("load-balancer-ip", FlagArity::Value),
    ("overrides", FlagArity::Value),
    ("override-type", FlagArity::Value),
    ("session-affinity", FlagArity::Value),
    ("min", FlagArity::Value),
    ("max", FlagArity::Value),
    ("cpu", FlagArity::Value),
    ("cpu-percent", FlagArity::Value),
    ("from-literal", FlagArity::Value),
    ("append-hash", FlagArity::Boolean),
    ("resource", FlagArity::Value),
    ("resource-name", FlagArity::Value),
    ("verb", FlagArity::Value),
    ("non-resource-url", FlagArity::Value),
    ("aggregation-rule", FlagArity::Value),
    ("role", FlagArity::Value),
    ("clusterrole", FlagArity::Value),
    ("group", FlagArity::Value),
    ("serviceaccount", FlagArity::Value),
    ("hard", FlagArity::Value),
    ("scopes", FlagArity::Value),
    ("min-available", FlagArity::Value),
    ("max-unavailable", FlagArity::Value),
    ("value", FlagArity::Value),
    ("global-default", FlagArity::Boolean),
    ("description", FlagArity::Value),
    ("preemption-policy", FlagArity::Value),
    ("class", FlagArity::Value),
    ("rule", FlagArity::Value),
    ("annotation", FlagArity::Value),
    ("default-backend", FlagArity::Value),
    ("tcp", FlagArity::Value),
    ("node-port", FlagArity::Value),
    ("clusterip", FlagArity::Value),
    ("docker-server", FlagArity::Value),
    ("docker-username", FlagArity::Value),
    ("docker-password", FlagArity::Value),
    ("docker-email", FlagArity::Value),
    ("windows-line-endings", FlagArity::Boolean),
];

/// Flags OneUptime AI may never use, and why.
pub(super) const DENIED_FLAG_GROUPS: &[(&str, &[&str])] = &[
    (
        "OneUptime AI may only use the cluster access it was given, never other credentials, another identity or another cluster",
        &["kubeconfig", "kuberc", "token", "server", "s", "as", "as-group", "as-uid", "as-user-extra", "context", "cluster", "user", "username", "password", "client-certificate", "client-key", "certificate-authority", "insecure-skip-tls-verify", "tls-server-name"],
    ),
    (
        "it makes kubectl read a file on the Runner (write templates and patches inline instead)",
        &["filename", "f", "kustomize", "k", "recursive", "R", "patch-file", "from-file", "from-env-file", "cert", "key"],
    ),
    (
        "it names the template that -o go-template-file reads from a file on the Runner (write it inline as -o go-template=... or -o jsonpath=... instead)",
        &["template"],
    ),
    (
        "it turns kubectl into a raw API client",
        &["raw"],
    ),
    (
        "it resolves Secret and ConfigMap references into their plaintext values (kubectl set env --list --resolve prints them)",
        &["resolve"],
    ),
    (
        "kubectl's own logging, profiling and cache flags write on the Runner or print request bodies and credentials",
        &["v", "vmodule", "log-file", "log-dir", "log-file-max-size", "log-backtrace-at", "log-flush-frequency", "alsologtostderr", "logtostderr", "add-dir-header", "one-output", "skip-headers", "skip-log-headers", "stderrthreshold", "profile", "profile-output", "cache-dir"],
    ),
    (
        "it needs a terminal or an editor",
        &["i", "interactive", "t", "tty", "stdin", "edit"],
    ),
    (
        "it has nothing to offer an SRE agent (kubectl explain documents resources)",
        &["h", "help", "warnings-as-errors", "disable-compression"],
    ),
];

pub(super) const OUTPUT_FORMATS: &[&str] = &[
    "json",
    "yaml",
    "name",
    "wide",
    "plaintext",
    "plaintext-openapiv2",
];

pub(super) const OUTPUT_FORMATS_WITH_ARGUMENT: &[&str] = &[
    "jsonpath",
    "jsonpath-as-json",
    "go-template",
    "template",
    "custom-columns",
];

pub(super) const FILE_OUTPUT_FORMATS: &[&str] = &[
    "go-template-file",
    "templatefile",
    "jsonpath-file",
    "custom-columns-file",
];

pub(super) const READ_VERBS: &[&str] = &[
    "get",
    "describe",
    "logs",
    "top",
    "events",
    "api-resources",
    "api-versions",
    "version",
    "explain",
];

pub(super) const RISKY_WRITE_VERBS: &[&str] = &[
    "patch",
    "set",
    "taint",
    "drain",
    "create",
    "expose",
    "autoscale",
];

pub(super) const NODE_NAME_VERBS: &[&str] = &["cordon", "uncordon", "drain"];

/// The writes the policy judges in branches of their own (`OWN_BRANCH_WRITE_VERBS`).
pub(super) const OWN_BRANCH_WRITE_VERBS: &[&str] = &[
    "rollout", "delete", "scale", "cordon", "uncordon", "label", "annotate",
];

/// The groups of reads named by their own word (`READ_COMMAND_GROUPS`).
pub(super) const READ_COMMAND_GROUPS: &[&str] = &["cluster-info", "auth"];

/// Whether `verb` is one OneUptime AI may run at all (`isVerbOneUptimeAiMayRun`): a read, a
/// write the policy judges, or a group of reads. Any other verb is denied.
pub(crate) fn is_command_ai_may_run(verb: &str) -> bool {
    READ_VERBS.contains(&verb)
        || RISKY_WRITE_VERBS.contains(&verb)
        || OWN_BRANCH_WRITE_VERBS.contains(&verb)
        || READ_COMMAND_GROUPS.contains(&verb)
}

pub(super) const DENIED_VERBS: &[&str] = &[
    "kuberc",
    "exec",
    "attach",
    "cp",
    "port-forward",
    "proxy",
    "debug",
    "run",
    "edit",
    "replace",
    "apply",
    "diff",
    "kustomize",
    "config",
    "certificate",
    "wait",
    "plugin",
    "completion",
    "options",
    "help",
    "alpha",
    "convert",
];

pub(super) const NEVER_DELETE_KINDS: &[&str] = &[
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

pub(super) const RESOURCE_CATEGORIES: &[&str] = &[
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
];

pub(super) const RBAC_KINDS: &[&str] =
    &["role", "clusterrole", "rolebinding", "clusterrolebinding"];

pub(super) const ADMISSION_AND_API_EXTENSION_KINDS: &[&str] = &[
    "mutatingwebhookconfiguration",
    "validatingwebhookconfiguration",
    "validatingadmissionpolicy",
    "validatingadmissionpolicybinding",
    "mutatingadmissionpolicy",
    "mutatingadmissionpolicybinding",
    "apiservice",
    "customresourcedefinition",
];

pub(super) const OBJECT_VERBS: &[&str] = &[
    "get",
    "describe",
    "delete",
    "label",
    "annotate",
    "patch",
    "scale",
    "autoscale",
    "expose",
    "taint",
    "rollout",
    "set",
];

pub(super) const ROLLOUT_SAFE_KINDS: &[&str] = &["deployment", "statefulset", "daemonset"];

pub(super) const SCALE_SAFE_KINDS: &[&str] = &["deployment", "statefulset", "replicaset"];

pub(super) const LABEL_SAFE_KINDS: &[&str] = &[
    "pod",
    "deployment",
    "statefulset",
    "daemonset",
    "replicaset",
    "job",
    "cronjob",
];

pub(super) const RESERVED_KEY_DOMAINS: &[&str] = &[
    "kubernetes.io",
    "k8s.io",
    "gatekeeper.sh",
    "kyverno.io",
    "argoproj.io",
    "eks.amazonaws.com",
    "iam.gke.io",
    "azure.workload.identity",
];

pub(super) const POD_SECURITY_PATCH_KEYS: &[&str] = &[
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

pub(super) const DENIED_CREATE_KINDS: &[&str] = &[
    "clusterrole",
    "clusterrolebinding",
    "role",
    "rolebinding",
    "serviceaccount",
];

pub(super) const IMAGE_WORKLOAD_CREATE_KINDS: &[&str] = &["deployment", "cronjob"];

pub(super) const CLUSTER_SCOPED_CREATE_KINDS: &[&str] = &["namespace", "priorityclass"];

pub(super) const SET_SUBCOMMANDS: &[&str] = &["env", "image", "resources", "selector"];

pub(super) const CLUSTER_SCOPED_KIND_GROUPS: &[(&str, &str)] = &[
    ("node", ""),
    ("namespace", ""),
    ("persistentvolume", ""),
    ("customresourcedefinition", "apiextensions.k8s.io"),
    ("clusterrole", "rbac.authorization.k8s.io"),
    ("clusterrolebinding", "rbac.authorization.k8s.io"),
    ("storageclass", "storage.k8s.io"),
    ("priorityclass", "scheduling.k8s.io"),
    ("apiservice", "apiregistration.k8s.io"),
    (
        "mutatingwebhookconfiguration",
        "admissionregistration.k8s.io",
    ),
    (
        "validatingwebhookconfiguration",
        "admissionregistration.k8s.io",
    ),
    ("validatingadmissionpolicy", "admissionregistration.k8s.io"),
    (
        "validatingadmissionpolicybinding",
        "admissionregistration.k8s.io",
    ),
    ("mutatingadmissionpolicy", "admissionregistration.k8s.io"),
    (
        "mutatingadmissionpolicybinding",
        "admissionregistration.k8s.io",
    ),
    ("certificatesigningrequest", "certificates.k8s.io"),
    ("ingressclass", "networking.k8s.io"),
    ("runtimeclass", "node.k8s.io"),
    ("csidriver", "storage.k8s.io"),
    ("csinode", "storage.k8s.io"),
    ("volumeattachment", "storage.k8s.io"),
    ("flowschema", "flowcontrol.apiserver.k8s.io"),
    ("prioritylevelconfiguration", "flowcontrol.apiserver.k8s.io"),
];

pub(super) const BUILTIN_KIND_GROUPS: &[(&str, &str)] = &[
    ("pod", ""),
    ("deployment", "apps"),
    ("statefulset", "apps"),
    ("daemonset", "apps"),
    ("replicaset", "apps"),
    ("job", "batch"),
    ("cronjob", "batch"),
    ("node", ""),
    ("namespace", ""),
    ("persistentvolume", ""),
    ("customresourcedefinition", "apiextensions.k8s.io"),
    ("clusterrole", "rbac.authorization.k8s.io"),
    ("clusterrolebinding", "rbac.authorization.k8s.io"),
    ("storageclass", "storage.k8s.io"),
    ("priorityclass", "scheduling.k8s.io"),
    ("apiservice", "apiregistration.k8s.io"),
    (
        "mutatingwebhookconfiguration",
        "admissionregistration.k8s.io",
    ),
    (
        "validatingwebhookconfiguration",
        "admissionregistration.k8s.io",
    ),
    ("validatingadmissionpolicy", "admissionregistration.k8s.io"),
    (
        "validatingadmissionpolicybinding",
        "admissionregistration.k8s.io",
    ),
    ("mutatingadmissionpolicy", "admissionregistration.k8s.io"),
    (
        "mutatingadmissionpolicybinding",
        "admissionregistration.k8s.io",
    ),
    ("certificatesigningrequest", "certificates.k8s.io"),
    ("ingressclass", "networking.k8s.io"),
    ("runtimeclass", "node.k8s.io"),
    ("csidriver", "storage.k8s.io"),
    ("csinode", "storage.k8s.io"),
    ("volumeattachment", "storage.k8s.io"),
    ("flowschema", "flowcontrol.apiserver.k8s.io"),
    ("prioritylevelconfiguration", "flowcontrol.apiserver.k8s.io"),
];

pub(super) const CREATE_SUBCOMMANDS: &[(&str, &str)] = &[
    ("namespace", "namespace"),
    ("ns", "namespace"),
    ("quota", "resourcequota"),
    ("resourcequota", "resourcequota"),
    ("secret", "secret"),
    ("configmap", "configmap"),
    ("cm", "configmap"),
    ("serviceaccount", "serviceaccount"),
    ("sa", "serviceaccount"),
    ("service", "service"),
    ("svc", "service"),
    ("deployment", "deployment"),
    ("deploy", "deployment"),
    ("clusterrole", "clusterrole"),
    ("clusterrolebinding", "clusterrolebinding"),
    ("role", "role"),
    ("rolebinding", "rolebinding"),
    ("poddisruptionbudget", "poddisruptionbudget"),
    ("pdb", "poddisruptionbudget"),
    ("priorityclass", "priorityclass"),
    ("pc", "priorityclass"),
    ("job", "job"),
    ("cronjob", "cronjob"),
    ("cj", "cronjob"),
    ("ingress", "ingress"),
    ("ing", "ingress"),
    ("token", "token"),
];

pub(super) const KIND_ALIASES: &[(&str, &str)] = &[
    ("po", "pod"),
    ("pods", "pod"),
    ("pod", "pod"),
    ("jobs", "job"),
    ("job", "job"),
    ("cj", "cronjob"),
    ("cronjobs", "cronjob"),
    ("cronjob", "cronjob"),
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
    ("rc", "replicationcontroller"),
    ("replicationcontrollers", "replicationcontroller"),
    ("replicationcontroller", "replicationcontroller"),
    ("hpa", "horizontalpodautoscaler"),
    ("horizontalpodautoscalers", "horizontalpodautoscaler"),
    ("horizontalpodautoscaler", "horizontalpodautoscaler"),
    ("svc", "service"),
    ("services", "service"),
    ("service", "service"),
    ("ep", "endpoints"),
    ("endpoints", "endpoints"),
    ("cm", "configmap"),
    ("configmaps", "configmap"),
    ("configmap", "configmap"),
    ("sa", "serviceaccount"),
    ("serviceaccounts", "serviceaccount"),
    ("serviceaccount", "serviceaccount"),
    ("ing", "ingress"),
    ("ingresses", "ingress"),
    ("ingress", "ingress"),
    ("ingressclasses", "ingressclass"),
    ("ingressclass", "ingressclass"),
    ("netpol", "networkpolicy"),
    ("networkpolicies", "networkpolicy"),
    ("networkpolicy", "networkpolicy"),
    ("pdb", "poddisruptionbudget"),
    ("poddisruptionbudgets", "poddisruptionbudget"),
    ("poddisruptionbudget", "poddisruptionbudget"),
    ("quota", "resourcequota"),
    ("resourcequotas", "resourcequota"),
    ("resourcequota", "resourcequota"),
    ("limits", "limitrange"),
    ("limitranges", "limitrange"),
    ("limitrange", "limitrange"),
    ("ns", "namespace"),
    ("namespaces", "namespace"),
    ("namespace", "namespace"),
    ("no", "node"),
    ("nodes", "node"),
    ("node", "node"),
    ("pv", "persistentvolume"),
    ("persistentvolumes", "persistentvolume"),
    ("persistentvolume", "persistentvolume"),
    ("pvc", "persistentvolumeclaim"),
    ("persistentvolumeclaims", "persistentvolumeclaim"),
    ("persistentvolumeclaim", "persistentvolumeclaim"),
    ("crd", "customresourcedefinition"),
    ("crds", "customresourcedefinition"),
    ("customresourcedefinitions", "customresourcedefinition"),
    ("customresourcedefinition", "customresourcedefinition"),
    ("roles", "role"),
    ("role", "role"),
    ("rolebindings", "rolebinding"),
    ("rolebinding", "rolebinding"),
    ("clusterroles", "clusterrole"),
    ("clusterrole", "clusterrole"),
    ("clusterrolebindings", "clusterrolebinding"),
    ("clusterrolebinding", "clusterrolebinding"),
    ("sc", "storageclass"),
    ("storageclasses", "storageclass"),
    ("storageclass", "storageclass"),
    ("secrets", "secret"),
    ("secret", "secret"),
    ("pc", "priorityclass"),
    ("priorityclasses", "priorityclass"),
    ("priorityclass", "priorityclass"),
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
    ("csr", "certificatesigningrequest"),
    ("certificatesigningrequests", "certificatesigningrequest"),
    ("certificatesigningrequest", "certificatesigningrequest"),
    ("runtimeclasses", "runtimeclass"),
    ("runtimeclass", "runtimeclass"),
    ("csidrivers", "csidriver"),
    ("csidriver", "csidriver"),
    ("csinodes", "csinode"),
    ("csinode", "csinode"),
    ("volumeattachments", "volumeattachment"),
    ("volumeattachment", "volumeattachment"),
    ("flowschemas", "flowschema"),
    ("flowschema", "flowschema"),
    ("prioritylevelconfigurations", "prioritylevelconfiguration"),
    ("prioritylevelconfiguration", "prioritylevelconfiguration"),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn s(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_string()).collect()
    }

    #[test]
    fn kubectl_command_tier_names_and_basic_tiering() {
        assert_eq!(KubectlCommandTier::Read.as_str(), "Read");
        assert_eq!(KubectlCommandTier::SafeWrite.as_str(), "SafeWrite");
        assert_eq!(KubectlCommandTier::RiskyWrite.as_str(), "RiskyWrite");
        assert_eq!(KubectlCommandTier::Denied.as_str(), "Denied");

        assert_eq!(
            evaluate_args(&s(&["get", "pods", "-n", "app"])).tier,
            KubectlCommandTier::Read
        );
        assert_eq!(
            evaluate_args(&s(&["rollout", "restart", "deployment/web", "-n", "app"])).tier,
            KubectlCommandTier::SafeWrite
        );
        assert_eq!(
            evaluate_args(&s(&["delete", "deployment/web", "-n", "app"])).tier,
            KubectlCommandTier::RiskyWrite
        );
        assert_eq!(
            evaluate_args(&s(&["get", "secrets", "-n", "app"])).tier,
            KubectlCommandTier::Denied
        );
    }
}
