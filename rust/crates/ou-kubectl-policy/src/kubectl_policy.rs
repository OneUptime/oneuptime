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

use std::collections::HashMap;

use crate::js_json::{self, JsJson};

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

const MAX_TOKENS: usize = 64;
pub(crate) const NO_VERB_MESSAGE: &str = "The command names no kubectl verb.";

/// Node's `FlagArity`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FlagArity {
    Boolean,
    Value,
    OptionalValue,
}

const VERB_FLAG_OVERRIDES: &[(&str, &str, FlagArity)] = &[
    ("logs", "p", FlagArity::Boolean),
    ("logs", "prefix", FlagArity::Boolean),
    ("top", "containers", FlagArity::Boolean),
    ("explain", "recursive", FlagArity::Boolean),
];

/// Flags kubectl reads before the command is found.
const GLOBAL_FLAGS: &[&str] = &["n", "namespace", "request-timeout", "match-server-version"];

pub(crate) const SUBCOMMAND_VERBS: &[&str] =
    &["rollout", "set", "create", "auth", "cluster-info", "top"];

/// The verbs whose subcommand has to be written out for the command to run at
/// all (`SUBCOMMAND_REQUIRED_VERBS`).
pub(crate) const SUBCOMMAND_REQUIRED_VERBS: &[&str] = &["rollout", "set", "create"];

const STREAMING_FLAGS: &[&str] = &["w", "watch", "watch-only", "follow"];

const OBJECT_OVERRIDE_FLAGS: &[&str] = &["overrides", "override-type"];

const CREDENTIAL_KINDS: &[&str] = &["secret"];

const SAFE_DELETE_KINDS: &[&str] = &["pod"];

const ALWAYS_HUMAN_VERB_REASONS: &[(&str, &str)] = &[
    (
        "drain",
        "kubectl drain evicts every pod on the node, in every namespace (kube-system and the OneUptime agent's own included), so a human always approves it",
    ),
    (
        "taint",
        "kubectl taint decides which pods a node keeps, in every namespace (kube-system and the OneUptime agent's own included; a NoExecute taint evicts the rest at once), so a human always approves it",
    ),
];

const NODE_PATCH_ALWAYS_HUMAN_REASON: &str = "kubectl patch of a Node can set, replace or clear its taints, which decide which pods the node keeps, in every namespace (kube-system and the OneUptime agent's own included; a NoExecute taint evicts the rest at once), so a human always approves it, whatever the patch body says (kubectl cordon and uncordon change scheduling on one node without one)";

const POD_SECURITY_KEY_DOMAIN: &str = "pod-security.kubernetes.io";
const APPARMOR_ANNOTATION_KEY_DOMAIN: &str = "apparmor.security.beta.kubernetes.io";
const RBAC_AGGREGATION_KEY_PREFIX: &str = "rbac.authorization.k8s.io/aggregate-to-";

/// Namespaces OneUptime AI never changes without a human
/// (`PROTECTED_KUBERNETES_NAMESPACES`).
const PROTECTED_KUBERNETES_NAMESPACES: &[&str] = &["kube-system", "kube-public", "kube-node-lease"];

const MAX_PATCH_BODY_DEPTH: usize = 64;

const HOST_FIELD_HANDLER_KEYS: &[&str] = &["httpget", "tcpsocket"];

const POD_SPEC_REPLACEMENT_DROPS: &str = "it replaces or removes a pod spec, a container or what holds them, and so drops the securityContext, serviceAccountName, command, args, volumes, volumeMounts and Secret references under it without naming any of them";

const POD_SPEC_REPLACEMENT_INSTEAD: &str = "patch the field itself (such as one container's image or resources, named in a strategic-merge patch, or /spec/template/spec/containers/0/image in a JSON patch), or use set image / set env / set resources";

/// Every flag OneUptime AI may use, and whether it takes a value.
const KNOWN_FLAGS: &[(&str, FlagArity)] = &[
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
const DENIED_FLAG_GROUPS: &[(&str, &[&str])] = &[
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

const OUTPUT_FORMATS: &[&str] = &[
    "json",
    "yaml",
    "name",
    "wide",
    "plaintext",
    "plaintext-openapiv2",
];

const OUTPUT_FORMATS_WITH_ARGUMENT: &[&str] = &[
    "jsonpath",
    "jsonpath-as-json",
    "go-template",
    "template",
    "custom-columns",
];

const FILE_OUTPUT_FORMATS: &[&str] = &[
    "go-template-file",
    "templatefile",
    "jsonpath-file",
    "custom-columns-file",
];

const READ_VERBS: &[&str] = &[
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

const RISKY_WRITE_VERBS: &[&str] = &[
    "patch",
    "set",
    "taint",
    "drain",
    "create",
    "expose",
    "autoscale",
];

const NODE_NAME_VERBS: &[&str] = &["cordon", "uncordon", "drain"];

/// The writes the policy judges in branches of their own (`OWN_BRANCH_WRITE_VERBS`).
const OWN_BRANCH_WRITE_VERBS: &[&str] = &[
    "rollout", "delete", "scale", "cordon", "uncordon", "label", "annotate",
];

/// The groups of reads named by their own word (`READ_COMMAND_GROUPS`).
const READ_COMMAND_GROUPS: &[&str] = &["cluster-info", "auth"];

/// Whether `verb` is one OneUptime AI may run at all (`isVerbOneUptimeAiMayRun`): a read, a
/// write the policy judges, or a group of reads. Any other verb is denied.
pub(crate) fn is_command_ai_may_run(verb: &str) -> bool {
    READ_VERBS.contains(&verb)
        || RISKY_WRITE_VERBS.contains(&verb)
        || OWN_BRANCH_WRITE_VERBS.contains(&verb)
        || READ_COMMAND_GROUPS.contains(&verb)
}

const DENIED_VERBS: &[&str] = &[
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

const NEVER_DELETE_KINDS: &[&str] = &[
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

const RESOURCE_CATEGORIES: &[&str] = &[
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

const RBAC_KINDS: &[&str] = &["role", "clusterrole", "rolebinding", "clusterrolebinding"];

const ADMISSION_AND_API_EXTENSION_KINDS: &[&str] = &[
    "mutatingwebhookconfiguration",
    "validatingwebhookconfiguration",
    "validatingadmissionpolicy",
    "validatingadmissionpolicybinding",
    "mutatingadmissionpolicy",
    "mutatingadmissionpolicybinding",
    "apiservice",
    "customresourcedefinition",
];

const OBJECT_VERBS: &[&str] = &[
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

const ROLLOUT_SAFE_KINDS: &[&str] = &["deployment", "statefulset", "daemonset"];

const SCALE_SAFE_KINDS: &[&str] = &["deployment", "statefulset", "replicaset"];

const LABEL_SAFE_KINDS: &[&str] = &[
    "pod",
    "deployment",
    "statefulset",
    "daemonset",
    "replicaset",
    "job",
    "cronjob",
];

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

const POD_SECURITY_PATCH_KEYS: &[&str] = &[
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

const DENIED_CREATE_KINDS: &[&str] = &[
    "clusterrole",
    "clusterrolebinding",
    "role",
    "rolebinding",
    "serviceaccount",
];

const IMAGE_WORKLOAD_CREATE_KINDS: &[&str] = &["deployment", "cronjob"];

const CLUSTER_SCOPED_CREATE_KINDS: &[&str] = &["namespace", "priorityclass"];

const SET_SUBCOMMANDS: &[&str] = &["env", "image", "resources", "selector"];

const CLUSTER_SCOPED_KIND_GROUPS: &[(&str, &str)] = &[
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

const BUILTIN_KIND_GROUPS: &[(&str, &str)] = &[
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

const CREATE_SUBCOMMANDS: &[(&str, &str)] = &[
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

const KIND_ALIASES: &[(&str, &str)] = &[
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

/// Whether JavaScript reads `c` as white space (`/\s/`, `trim()`): Unicode's,
/// without U+0085 and with U+FEFF.
pub(crate) fn is_js_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{FEFF}'
}

/// JavaScript's `trim()`: its white space is Unicode's, without U+0085 and
/// with U+FEFF.
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_space)
}

/// `normalizeKubectlFlagName`: kubectl reads `_` in a flag name as `-`.
pub(crate) fn normalize_kubectl_flag_name(name: &str) -> String {
    name.replace('_', "-")
}

/// `isProtectedKubernetesNamespace`.
fn is_protected_namespace(namespace: &str) -> bool {
    PROTECTED_KUBERNETES_NAMESPACES.contains(&js_trim(namespace).to_lowercase().as_str())
}

fn lookup<'a, T: Copy>(table: &'a [(&'a str, T)], key: &str) -> Option<T> {
    table
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, value)| *value)
}

/// The argv split into words and flags (`ParsedArgs`).
pub(crate) struct ParsedArgs {
    pub(crate) positionals: Vec<String>,
    pub(crate) flags: HashMap<String, Vec<String>>,
    /// The first problem met.
    pub(crate) violation: Option<String>,
}

impl ParsedArgs {
    fn has(&self, name: &str) -> bool {
        self.flags.contains_key(name)
    }

    fn values(&self, name: &str) -> &[String] {
        self.flags.get(name).map_or(&[], Vec::as_slice)
    }

    fn positional(&self, index: usize) -> &str {
        self.positionals.get(index).map_or("", String::as_str)
    }

    /// The first flag that has kubectl make other objects than the command
    /// names, if one is given.
    pub(crate) fn object_override_flag(&self) -> Option<&'static str> {
        OBJECT_OVERRIDE_FLAGS
            .iter()
            .copied()
            .find(|flag| self.has(flag))
    }
}

/// `lookupFlag`: a flag's arity, and why it may not be used at all.
fn lookup_flag(name: &str, verb: Option<&str>) -> (FlagArity, Option<String>) {
    if let Some((_, _, arity)) = VERB_FLAG_OVERRIDES
        .iter()
        .find(|(overridden, flag, _)| Some(*overridden) == verb && *flag == name)
    {
        return (*arity, None);
    }
    if let Some((reason, _)) = DENIED_FLAG_GROUPS
        .iter()
        .find(|(_, flags)| flags.contains(&name))
    {
        return (
            FlagArity::Boolean,
            Some(format!("is not allowed: {reason}")),
        );
    }
    match lookup(KNOWN_FLAGS, name) {
        Some(arity) => (arity, None),
        None => (
            FlagArity::Boolean,
            Some("is not a kubectl flag OneUptime AI may use (an unknown flag could hide the verb or the resource behind its value, so it is refused rather than guessed)".to_string()),
        ),
    }
}

/// Keeps the first problem met.
fn problem(violation: &mut Option<String>, text: String) {
    violation.get_or_insert(text);
}

fn record(flags: &mut HashMap<String, Vec<String>>, name: &str, value: &str) {
    flags
        .entry(name.to_string())
        .or_default()
        .push(value.to_string());
}

/// `parseArgs`: the argv split exactly as kubectl's flag parser will split
/// it, recording the first problem and reading on.
pub(crate) fn parse_args(args: &[String]) -> ParsedArgs {
    let mut parsed = ParsedArgs {
        positionals: Vec::new(),
        flags: HashMap::new(),
        violation: None,
    };
    let mut verb: Option<String> = None;
    let mut subcommand: Option<String> = None;
    let mut after_double_dash = false;
    let mut index = 0;
    while index < args.len() {
        let token = args[index].as_str();
        let next = args.get(index + 1);
        index += 1;
        if after_double_dash || !token.starts_with('-') || token == "-" {
            parsed.positionals.push(token.to_string());
            if verb.is_none() {
                verb = Some(token.to_lowercase());
            } else if subcommand.is_none() {
                subcommand = Some(token.to_lowercase());
            }
            continue;
        }
        // The command kubectl runs is found once the words name the verb,
        // and its subcommand where it takes one; until then only the
        // global flags may come.
        let command_found = verb
            .as_deref()
            .is_some_and(|verb| !SUBCOMMAND_VERBS.contains(&verb) || subcommand.is_some());
        let ordering = |name: &str, shown: &str| -> Option<String> {
            if command_found || GLOBAL_FLAGS.contains(&name) {
                return None;
            }
            let after = match &verb {
                None => "the verb".to_string(),
                Some(verb) => format!("the kubectl {verb} subcommand"),
            };
            Some(format!("the {shown} flag must come after {after}: kubectl picks the command before it parses flags and would take the word after this flag as its value"))
        };
        if token == "--" {
            if !command_found {
                problem(
                    &mut parsed.violation,
                    "\"--\" must come after the verb".to_string(),
                );
            }
            after_double_dash = true;
            continue;
        }
        if let Some(body) = token.strip_prefix("--") {
            let (raw_name, inline) = match body.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (body, None),
            };
            let name = normalize_kubectl_flag_name(raw_name);
            if name.is_empty() || name.starts_with('-') {
                problem(
                    &mut parsed.violation,
                    format!("\"{token}\" is not valid flag syntax"),
                );
                continue;
            }
            let (arity, refusal) = lookup_flag(&name, verb.as_deref());
            match (refusal, ordering(&name, &format!("--{raw_name}"))) {
                (Some(refusal), _) => problem(
                    &mut parsed.violation,
                    format!("the --{raw_name} flag {refusal}"),
                ),
                (None, Some(ordering)) => problem(&mut parsed.violation, ordering),
                (None, None) => {}
            }
            match (inline, next) {
                (Some(value), _) => record(&mut parsed.flags, &name, value),
                (None, Some(value)) if arity == FlagArity::Value => {
                    record(&mut parsed.flags, &name, value);
                    index += 1;
                }
                (None, _) => record(&mut parsed.flags, &name, ""),
            }
            continue;
        }
        // "-abc": a cluster of short flags, read letter by letter.
        let mut rest = &token[1..];
        while let Some(letter) = rest.chars().next() {
            let after_letter = &rest[letter.len_utf8()..];
            let letter_text = letter.to_string();
            let (arity, refusal) = lookup_flag(&letter_text, verb.as_deref());
            let single = format!("-{letter}");
            let place = if token == single || token.starts_with(&format!("-{letter}=")) {
                String::new()
            } else {
                format!(" (in \"{token}\")")
            };
            match (refusal, ordering(&letter_text, &format!("{single}{place}"))) {
                (Some(refusal), _) => problem(
                    &mut parsed.violation,
                    format!("the {single} flag{place} {refusal}"),
                ),
                (None, Some(ordering)) => problem(&mut parsed.violation, ordering),
                (None, None) => {}
            }
            // "-n=web"
            if let Some(value) = after_letter.strip_prefix('=') {
                record(&mut parsed.flags, &letter_text, value);
                break;
            }
            // A boolean (or optional-value) letter: the next letter is
            // another flag.
            if arity != FlagArity::Value {
                record(&mut parsed.flags, &letter_text, "");
                rest = after_letter;
                continue;
            }
            // "-nweb", "-n web", or "-n" last.
            if !after_letter.is_empty() {
                record(&mut parsed.flags, &letter_text, after_letter);
            } else if let Some(value) = next {
                record(&mut parsed.flags, &letter_text, value);
                index += 1;
            } else {
                record(&mut parsed.flags, &letter_text, "");
            }
            break;
        }
    }
    parsed
}

/// `renderDisplayCommand`: the argv as a shell would read it, after
/// "kubectl".
pub fn render_display_command(args: &[String]) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c);
    std::iter::once("kubectl".to_string())
        .chain(args.iter().map(|arg| {
            if arg.is_empty() {
                "''".to_string()
            } else if arg.chars().all(safe) {
                arg.clone()
            } else {
                format!("'{}'", arg.replace('\'', "'\\''"))
            }
        }))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `findStreamingFlag`: a flag that streams until kubectl is killed, unless
/// switched off.
fn find_streaming_flag(parsed: &ParsedArgs) -> Option<String> {
    STREAMING_FLAGS.iter().find_map(|name| {
        parsed.values(name).iter().find(|value| *value != "false").map(|_| {
            let shown = if name.len() == 1 {
                format!("-{name}")
            } else {
                format!("--{name}")
            };
            format!("the {shown} flag streams until kubectl is killed; OneUptime AI reads a bounded snapshot ({shown}=false is fine)")
        })
    })
}

/// `findOutputFormatProblem`: every -o/--output value must be an inline
/// format kubectl prints itself.
fn find_output_format_problem(parsed: &ParsedArgs) -> Option<String> {
    for value in parsed.values("o").iter().chain(parsed.values("output")) {
        let lower = value.to_lowercase();
        let (format, has_argument) = match lower.split_once('=') {
            Some((format, _)) => (format, true),
            None => (lower.as_str(), false),
        };
        if FILE_OUTPUT_FORMATS.contains(&format) {
            return Some(format!("the output format \"{value}\" makes kubectl read a file on the Runner and echo it; write the template inline (-o jsonpath=..., -o go-template=..., -o custom-columns=...)"));
        }
        if OUTPUT_FORMATS_WITH_ARGUMENT.contains(&format) {
            if !has_argument {
                return Some(format!("the output format \"{value}\" needs its template inline: -o {format}=... (--template is not allowed)"));
            }
            continue;
        }
        if has_argument || !OUTPUT_FORMATS.contains(&format) {
            return Some(format!("the output format \"{value}\" is not one OneUptime AI may use (json, yaml, name, wide, jsonpath=..., go-template=..., custom-columns=...)"));
        }
    }
    None
}

/// The objects an argv names (`NamedKinds`).
pub(crate) struct NamedKinds {
    /// The kinds, normalized, without repeats, in the order first named.
    kinds: Vec<String>,
    /// The kinds as written.
    raw_kinds: Vec<String>,
    named_count: usize,
    names: Vec<String>,
}

impl NamedKinds {
    fn has(&self, kind: &str) -> bool {
        self.kinds.iter().any(|named| named == kind)
    }

    /// The kind as written and the name of the one object named, when there
    /// is just one (`isOneNamedObject`).
    pub(crate) fn only_object(&self) -> Option<(&str, &str)> {
        match (&self.raw_kinds[..], &self.names[..], self.named_count) {
            ([kind], [name], 1) if !kind.is_empty() && !name.is_empty() => Some((kind, name)),
            _ => None,
        }
    }

    /// `isOneNamedObject`.
    fn is_one_named_object(&self) -> bool {
        self.named_count == 1 && self.raw_kinds.len() == 1
    }

    /// `everyBuiltinKindIn`.
    fn every_builtin_kind_in(&self, allowed: &[&str]) -> bool {
        !self.raw_kinds.is_empty()
            && self
                .raw_kinds
                .iter()
                .all(|raw| builtin_kind(raw).is_some_and(|kind| allowed.contains(&kind)))
    }

    /// `namesBuiltinNode`.
    fn names_builtin_node(&self) -> bool {
        self.raw_kinds
            .iter()
            .any(|raw| builtin_kind(raw) == Some("node"))
    }
}

/// `normalizeKind`: a written kind's head, through the aliases.
pub(crate) fn normalize_kind(token: &str) -> String {
    let lower = token.to_lowercase();
    let head = lower
        .split('.')
        .next()
        .filter(|head| !head.is_empty())
        .unwrap_or(&lower);
    lookup(KIND_ALIASES, head).map_or_else(|| head.to_string(), str::to_string)
}

/// `builtinKind`: the built-in kind a written kind names (`TYPE`,
/// `TYPE.GROUP` or `TYPE.VERSION.GROUP`), if it names one.
fn builtin_kind(token: &str) -> Option<&'static str> {
    let lower = token.to_lowercase();
    let parts: Vec<&str> = lower.split('.').collect();
    let kind = lookup(KIND_ALIASES, parts[0])?;
    let group = lookup(BUILTIN_KIND_GROUPS, kind)?;
    let names_group = |from: usize| {
        parts
            .get(from..)
            .is_some_and(|rest| rest.join(".") == group)
    };
    (parts.len() == 1 || names_group(1) || (parts.len() >= 3 && names_group(2))).then_some(kind)
}

/// `namesOnlyNodes`.
fn names_only_nodes(tokens: &[String]) -> bool {
    tokens.iter().all(|token| match token.split_once('/') {
        None => true,
        Some((kind, _)) => builtin_kind(kind) == Some("node"),
    })
}

/// `namedKinds`.
fn named_kinds(tokens: &[String]) -> NamedKinds {
    let mut targets = NamedKinds {
        kinds: Vec::new(),
        raw_kinds: Vec::new(),
        named_count: 0,
        names: Vec::new(),
    };
    let add_kind = |targets: &mut NamedKinds, raw: &str| {
        targets.raw_kinds.push(raw.to_string());
        let kind = normalize_kind(raw);
        if !targets.has(&kind) {
            targets.kinds.push(kind);
        }
    };
    for (index, token) in tokens.iter().enumerate() {
        if let Some((kind, name)) = token.split_once('/') {
            add_kind(&mut targets, kind);
            targets.names.push(name.to_string());
            targets.named_count += 1;
        } else if index == 0 {
            for part in token.split(',') {
                add_kind(&mut targets, part);
            }
        } else {
            targets.names.push(token.clone());
            targets.named_count += 1;
        }
    }
    targets
}

/// `readsObjectsThenPairs`: verbs whose objects are followed by KEY=VALUE
/// pairs.
pub(crate) fn reads_objects_then_pairs(verb: &str, subcommand: &str) -> bool {
    matches!(verb, "label" | "annotate" | "taint")
        || (verb == "set" && matches!(subcommand, "image" | "env"))
}

/// `objectTokens`: the words that name objects.
fn object_tokens(verb: &str, positionals: &[String]) -> Vec<String> {
    let start = if matches!(verb, "rollout" | "set") {
        2
    } else {
        1
    };
    let words = positionals.get(start..).unwrap_or_default();
    let subcommand = positionals
        .get(1)
        .map_or(String::new(), |word| word.to_lowercase());
    if !reads_objects_then_pairs(verb, &subcommand) {
        return words.to_vec();
    }
    words
        .iter()
        .take_while(|token| !token.contains('=') && !token.ends_with('-'))
        .cloned()
        .collect()
}

/// `commandTargets`.
pub(crate) fn command_targets(verb: &str, positionals: &[String]) -> NamedKinds {
    if verb == "delete" {
        return named_kinds(positionals.get(1..).unwrap_or_default());
    }
    if OBJECT_VERBS.contains(&verb) {
        named_kinds(&object_tokens(verb, positionals))
    } else {
        named_kinds(&[])
    }
}

/// `describeAlwaysHumanWrite`.
fn describe_always_human_write(verb: &str, targets: &NamedKinds) -> Option<&'static str> {
    lookup(ALWAYS_HUMAN_VERB_REASONS, verb).or_else(|| {
        (verb == "patch" && targets.names_builtin_node()).then_some(NODE_PATCH_ALWAYS_HUMAN_REASON)
    })
}

/// `labelKeys`: the keys a label or annotate command sets or removes.
fn label_keys(verb: &str, positionals: &[String]) -> Vec<String> {
    let start = 1 + object_tokens(verb, positionals).len();
    positionals
        .get(start..)
        .unwrap_or_default()
        .iter()
        .filter_map(|token| match token.split_once('=') {
            Some((key, _)) => Some(key.to_string()),
            None => token.strip_suffix('-').map(str::to_string),
        })
        .collect()
}

fn key_domain(key: &str) -> String {
    key.split_once('/')
        .map_or(String::new(), |(domain, _)| domain.to_lowercase())
}

fn is_domain_or_subdomain(domain: &str, of: &str) -> bool {
    domain == of || domain.ends_with(&format!(".{of}"))
}

fn is_reserved_key(key: &str) -> bool {
    let domain = key_domain(key);
    !domain.is_empty()
        && RESERVED_KEY_DOMAINS
            .iter()
            .any(|reserved| is_domain_or_subdomain(&domain, reserved))
}

fn is_pod_security_key(key: &str) -> bool {
    is_domain_or_subdomain(&key_domain(key), POD_SECURITY_KEY_DOMAIN)
}

fn is_app_armor_annotation_key(key: &str) -> bool {
    is_domain_or_subdomain(&key_domain(key), APPARMOR_ANNOTATION_KEY_DOMAIN)
}

fn is_rbac_aggregation_key(key: &str) -> bool {
    key.to_lowercase().starts_with(RBAC_AGGREGATION_KEY_PREFIX)
}

/// The patch types a patch is read as (`PatchType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PatchType {
    Strategic,
    Merge,
    Json,
}

/// `readPatchTypes`: an unknown type could be any of them.
fn read_patch_types(values: &[String]) -> Vec<PatchType> {
    let all = [PatchType::Strategic, PatchType::Merge, PatchType::Json];
    if values.is_empty() {
        return vec![PatchType::Strategic];
    }
    let mut types = Vec::new();
    for value in values {
        let named: &[PatchType] = match js_trim(value).to_lowercase().as_str() {
            "strategic" => &all[0..1],
            "merge" => &all[1..2],
            "json" => &all[2..3],
            _ => &all,
        };
        for patch_type in named {
            if !types.contains(patch_type) {
                types.push(*patch_type);
            }
        }
    }
    types
}

/// Where a key path stands in a pod template (`PodSpecPathStep`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PodSpecPathStep {
    PodSpecOrAbove,
    ContainerList,
    Container,
    EnvList,
    EnvEntry,
    ValueFrom,
}

/// `LIST_ELEMENT_STEPS`: what an element of a list step is.
fn list_element_step(step: PodSpecPathStep) -> Option<PodSpecPathStep> {
    match step {
        PodSpecPathStep::ContainerList => Some(PodSpecPathStep::Container),
        PodSpecPathStep::EnvList => Some(PodSpecPathStep::EnvEntry),
        _ => None,
    }
}

/// `nextPodSpecPathStep` (`POD_SPEC_PATH_STEPS`).
fn next_pod_spec_path_step(step: PodSpecPathStep, key: &str) -> Option<PodSpecPathStep> {
    if let Some(element) = list_element_step(step) {
        return Some(element);
    }
    match (step, key.to_lowercase().as_str()) {
        (PodSpecPathStep::PodSpecOrAbove, "spec" | "template" | "jobtemplate") => {
            Some(PodSpecPathStep::PodSpecOrAbove)
        }
        (PodSpecPathStep::PodSpecOrAbove, "containers") => Some(PodSpecPathStep::ContainerList),
        (PodSpecPathStep::Container, "env") => Some(PodSpecPathStep::EnvList),
        (PodSpecPathStep::EnvEntry, "valuefrom") => Some(PodSpecPathStep::ValueFrom),
        _ => None,
    }
}

/// `decodeJsonPointerSegment`.
fn decode_json_pointer_segment(segment: &str) -> String {
    segment.replace("~1", "/").replace("~0", "~")
}

/// `describePodSpecPath`.
fn describe_pod_spec_path(segments: &[String]) -> String {
    if segments.is_empty() {
        "the whole object".to_string()
    } else {
        format!("/{}", segments.join("/"))
    }
}

/// `findPatchBodyProblem`: why a patch body may not be applied.
fn find_patch_body_problem(body: &str, patch_types: &[PatchType]) -> Option<String> {
    // A value at depth 65 already makes the body too deep.
    let Some(parsed) = js_json::parse(body, MAX_PATCH_BODY_DEPTH + 1) else {
        return Some("kubectl patch with a body that is not JSON is never allowed for OneUptime AI: kubectl reads any other body as YAML, whose tags, anchors and merge keys can spell a field name that appears nowhere in the text (write the patch body as JSON, e.g. -p '{\"spec\":{\"replicas\":3}}')".to_string());
    };
    match find_forbidden_json_field(&parsed, "") {
        Some(ForbiddenField::TooDeep) => Some(format!("kubectl patch with a body nested more than {MAX_PATCH_BODY_DEPTH} levels deep is never allowed for OneUptime AI (no fix needs one)")),
        Some(ForbiddenField::Named(field)) if is_pod_security_key(&field) => Some(format!("kubectl patch of {field} is never allowed for OneUptime AI: Pod Security Admission reads these labels to decide whether privileged pods may run in a namespace")),
        Some(ForbiddenField::Named(field)) => Some(format!("kubectl patch that touches {field} is never allowed for OneUptime AI: it changes which identity, privileges, host access, Secrets or program a pod runs with (patch other fields, or use set image / set env / set resources)")),
        None => find_pod_spec_replacement(&parsed, patch_types),
    }
}

/// What `findForbiddenJsonField` finds.
enum ForbiddenField {
    Named(String),
    /// `PATCH_BODY_TOO_DEEP`.
    TooDeep,
}

/// `forbiddenFieldInName`.
fn forbidden_field_in_name(name: &str, parent_key: &str) -> Option<String> {
    if POD_SECURITY_PATCH_KEYS.contains(&name.to_lowercase().as_str())
        || is_pod_security_key(name)
        || is_app_armor_annotation_key(name)
    {
        return Some(name.to_string());
    }
    (name.to_lowercase() == "host"
        && HOST_FIELD_HANDLER_KEYS.contains(&parent_key.to_lowercase().as_str()))
    .then(|| format!("{parent_key}.{name}"))
}

/// `jsonPointerSegments`.
fn json_pointer_segments(pointer: &str) -> Vec<String> {
    pointer
        .split('/')
        .map(decode_json_pointer_segment)
        .collect()
}

/// `forbiddenFieldInPath`.
fn forbidden_field_in_path(path: &str) -> Option<String> {
    let segments = json_pointer_segments(path);
    segments.iter().enumerate().find_map(|(index, segment)| {
        let parent = if index > 0 {
            segments[index - 1].as_str()
        } else {
            ""
        };
        forbidden_field_in_name(segment, parent)
    })
}

/// `findForbiddenJsonField`: the first field, depth first, that a patch may
/// never touch; or that the body nests too deep to read. Values the reader
/// did not keep ([`JsJson::Deep`]) are the ones nested too deep.
fn find_forbidden_json_field(value: &JsJson, parent_key: &str) -> Option<ForbiddenField> {
    match value {
        JsJson::Deep => Some(ForbiddenField::TooDeep),
        JsJson::Array(items) => items
            .iter()
            .find_map(|item| find_forbidden_json_field(item, "")),
        JsJson::Object(entries) => {
            let is_operation = entries.iter().any(|(key, _)| key == "op");
            let operation_value_parent = entries
                .iter()
                .find(|(key, _)| key == "path")
                .and_then(|(_, path)| match (is_operation, path) {
                    (true, JsJson::String(path)) => json_pointer_segments(path).pop(),
                    _ => None,
                })
                .unwrap_or_default();
            for (key, child) in entries {
                let found = forbidden_field_in_name(key, parent_key)
                    // "$deleteFromPrimitiveList/securityContext" names the
                    // field after the slash.
                    .or_else(|| {
                        key.split_once('/')
                            .filter(|_| key.starts_with('$'))
                            .and_then(|(_, field)| forbidden_field_in_name(field, parent_key))
                    })
                    .or_else(|| match child {
                        JsJson::String(path)
                            if is_operation && (key == "path" || key == "from") =>
                        {
                            forbidden_field_in_path(path)
                        }
                        _ => None,
                    })
                    .map(ForbiddenField::Named)
                    .or_else(|| {
                        let parent = if is_operation && key == "value" {
                            operation_value_parent.as_str()
                        } else {
                            key.as_str()
                        };
                        find_forbidden_json_field(child, parent)
                    });
                if found.is_some() {
                    return found;
                }
            }
            None
        }
        _ => None,
    }
}

/// `findPodSpecReplacement`: a patch that replaces or removes a pod spec, a
/// container or what holds them.
fn find_pod_spec_replacement(parsed: &JsJson, patch_types: &[PatchType]) -> Option<String> {
    match parsed {
        JsJson::Array(operations) => operations.iter().find_map(|operation| match operation {
            JsJson::Object(operation) => find_json_patch_replacement(operation),
            _ => None,
        }),
        JsJson::Object(map) => {
            find_object_patch_replacement(map, PodSpecPathStep::PodSpecOrAbove, &[], patch_types)
        }
        _ => None,
    }
}

/// `findObjectPatchReplacement` for a strategic-merge or merge patch. The
/// body is never deeper than the depth Node stops at here.
fn find_object_patch_replacement(
    map: &[(String, JsJson)],
    step: PodSpecPathStep,
    segments: &[String],
    patch_types: &[PatchType],
) -> Option<String> {
    for (key, value) in map {
        if key.starts_with('$') {
            return Some(format!("kubectl patch with the strategic-merge directive \"{key}\" at {} is never allowed for OneUptime AI: {POD_SPEC_REPLACEMENT_DROPS} ({POD_SPEC_REPLACEMENT_INSTEAD})", describe_pod_spec_path(segments)));
        }
        let Some(next) = next_pod_spec_path_step(step, key) else {
            continue;
        };
        let mut path = segments.to_vec();
        path.push(key.clone());
        let place = describe_pod_spec_path(&path);
        if *value == JsJson::Null {
            return Some(format!("kubectl patch that sets {place} to null is never allowed for OneUptime AI: {POD_SPEC_REPLACEMENT_DROPS} ({POD_SPEC_REPLACEMENT_INSTEAD})"));
        }
        let Some(element) = list_element_step(next) else {
            let JsJson::Object(child) = value else {
                return Some(format!("kubectl patch that sets {place} to something other than an object is never allowed for OneUptime AI: {POD_SPEC_REPLACEMENT_DROPS} ({POD_SPEC_REPLACEMENT_INSTEAD})"));
            };
            match find_object_patch_replacement(child, next, &path, patch_types) {
                Some(problem) => return Some(problem),
                None => continue,
            }
        };
        if patch_types.contains(&PatchType::Merge) {
            return Some(format!("kubectl patch --type=merge that sets {place} is never allowed for OneUptime AI: a merge patch replaces a list wholesale, so {POD_SPEC_REPLACEMENT_DROPS} (use a strategic-merge patch that names the container, or set image / set env / set resources)"));
        }
        let JsJson::Array(items) = value else {
            return Some(format!("kubectl patch that sets {place} to something other than a list is never allowed for OneUptime AI: {POD_SPEC_REPLACEMENT_DROPS} ({POD_SPEC_REPLACEMENT_INSTEAD})"));
        };
        for (index, item) in items.iter().enumerate() {
            let JsJson::Object(item) = item else {
                continue;
            };
            let mut item_path = path.clone();
            item_path.push(index.to_string());
            if let Some(problem) =
                find_object_patch_replacement(item, element, &item_path, patch_types)
            {
                return Some(problem);
            }
        }
    }
    None
}

/// Where a JSON pointer lands in a pod template, and whether it names a
/// position in a list (`readJsonPatchTarget`).
fn read_json_patch_target(pointer: &str) -> Option<(PodSpecPathStep, bool)> {
    let mut step = PodSpecPathStep::PodSpecOrAbove;
    let mut is_list_position = false;
    if pointer.is_empty() {
        return Some((step, is_list_position));
    }
    for segment in pointer.split('/').skip(1).map(decode_json_pointer_segment) {
        is_list_position = list_element_step(step).is_some()
            && (segment == "-"
                || (!segment.is_empty() && segment.bytes().all(|b| b.is_ascii_digit())));
        step = next_pod_spec_path_step(step, &segment)?;
    }
    Some((step, is_list_position))
}

/// `describeJsonPointer`.
fn describe_json_pointer(pointer: &str) -> &str {
    if pointer.is_empty() {
        "the whole object"
    } else {
        pointer
    }
}

/// `findJsonPatchReplacement`: a JSON-patch operation that replaces or
/// removes a pod spec, a container or what holds them.
fn find_json_patch_replacement(operation: &[(String, JsJson)]) -> Option<String> {
    let field = |name: &str| {
        operation
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
    };
    let op = field("op");
    let op_text = op.map_or_else(|| "undefined".to_string(), js_json::js_string);
    let is_op = |name: &str| matches!(op, Some(JsJson::String(op)) if op == name);
    if is_op("test") {
        return None;
    }
    if let Some(JsJson::String(path)) = field("path") {
        if let Some((_, is_list_position)) = read_json_patch_target(path) {
            if !(is_op("add") && is_list_position) {
                return Some(format!("kubectl patch with a JSON-patch \"{op_text}\" of {} is never allowed for OneUptime AI: {POD_SPEC_REPLACEMENT_DROPS} ({POD_SPEC_REPLACEMENT_INSTEAD})", describe_json_pointer(path)));
            }
        }
    }
    match field("from") {
        Some(JsJson::String(from)) if !is_op("add") && read_json_patch_target(from).is_some() => {
            Some(format!("kubectl patch with a JSON-patch \"{op_text}\" from {} is never allowed for OneUptime AI: {POD_SPEC_REPLACEMENT_DROPS} ({POD_SPEC_REPLACEMENT_INSTEAD})", describe_json_pointer(from)))
        }
        _ => None,
    }
}

/// `KubectlPolicy.evaluateArgs`: how far OneUptime AI may run `args` (the
/// argv after "kubectl"), and why.
pub fn evaluate_args(args: &[String]) -> KubectlPolicyResult {
    let display_command = render_display_command(args);
    let deny = |reason: String, verb: &str| KubectlPolicyResult {
        tier: KubectlCommandTier::Denied,
        reason,
        args: args.to_vec(),
        verb: verb.to_string(),
        display_command: display_command.clone(),
        namespace: None,
        protected_namespace: None,
        requires_human: false,
    };

    if args.is_empty() {
        return deny(NO_VERB_MESSAGE.to_string(), "");
    }
    if args.len() > MAX_TOKENS {
        return deny(
            format!("A kubectl command may have at most {MAX_TOKENS} arguments."),
            "",
        );
    }
    if args.iter().any(|arg| arg.contains(['\n', '\r', '\0'])) {
        return deny("Arguments may not contain line breaks.".to_string(), "");
    }

    let parsed = parse_args(args);
    let raw_verb = parsed.positional(0);
    let verb = raw_verb.to_lowercase();
    let verb = verb.as_str();

    if DENIED_VERBS.contains(&verb) {
        return deny(
            format!("kubectl {verb} is not allowed for OneUptime AI"),
            verb,
        );
    }
    if let Some(violation) = &parsed.violation {
        return deny(violation.clone(), "");
    }
    if verb.is_empty() {
        return deny(NO_VERB_MESSAGE.to_string(), "");
    }
    // kubectl matches commands case-sensitively: "Delete" is not delete
    // but a kubectl-Delete plugin.
    if raw_verb != verb {
        return deny(format!("kubectl matches commands case-sensitively, so \"{raw_verb}\" is not kubectl {verb}: kubectl would look for a kubectl-{raw_verb} plugin on the Runner (write the verb in lowercase)"), verb);
    }

    let raw_subcommand = parsed.positional(1);
    let subcommand = raw_subcommand.to_lowercase();
    let subcommand = subcommand.as_str();
    if SUBCOMMAND_VERBS.contains(&verb) && raw_subcommand != subcommand {
        return deny(format!("kubectl matches commands case-sensitively, so \"{raw_subcommand}\" is not the kubectl {verb} {subcommand} command (write the subcommand in lowercase)"), &format!("{verb} {subcommand}"));
    }
    if let Some(problem) = find_streaming_flag(&parsed) {
        return deny(problem, "");
    }
    if let Some(problem) = find_output_format_problem(&parsed) {
        return deny(problem, "");
    }

    // kubectl uses the last of several namespaces, while a reader sees the
    // first.
    let namespace_values: Vec<&String> = parsed
        .values("n")
        .iter()
        .chain(parsed.values("namespace"))
        .collect();
    if namespace_values.len() > 1 {
        let listed: Vec<String> = namespace_values
            .iter()
            .map(|value| format!("\"{value}\""))
            .collect();
        return deny(format!("the namespace is set more than once ({}); kubectl silently uses the last one, so set -n once", listed.join(", ")), verb);
    }
    let namespace = namespace_values.first().map(|value| value.to_string());

    let has_all_namespaces = parsed.has("A") || parsed.has("all-namespaces");
    let has_all = parsed.has("all");
    let has_selector = parsed.has("l") || parsed.has("selector") || parsed.has("field-selector");
    let has_force = parsed.has("force");

    let targets = command_targets(verb, &parsed.positionals);
    let always_human_reason = describe_always_human_write(verb, &targets);
    let create_kind = (verb == "create")
        .then(|| lookup(CREATE_SUBCOMMANDS, raw_subcommand))
        .flatten();

    // A cluster-scoped write has no namespace for -n to protect.
    let is_cluster_scoped_write = (NODE_NAME_VERBS.contains(&verb)
        && names_only_nodes(parsed.positionals.get(1..).unwrap_or_default()))
        || create_kind.is_some_and(|kind| CLUSTER_SCOPED_CREATE_KINDS.contains(&kind))
        || targets.every_builtin_kind_in(&cluster_scoped_kinds());

    let protected_namespace = match &namespace {
        Some(namespace) if !is_cluster_scoped_write && is_protected_namespace(namespace) => {
            Some(js_trim(namespace).to_lowercase())
        }
        _ if targets.has("namespace") => targets
            .names
            .iter()
            .find(|name| is_protected_namespace(name))
            .map(|name| js_trim(name).to_lowercase()),
        _ => None,
    };

    let allowed = |tier: KubectlCommandTier, reason: String, verb_label: &str| {
        let mut result = KubectlPolicyResult {
            tier,
            reason,
            args: args.to_vec(),
            verb: verb_label.to_string(),
            display_command: display_command.clone(),
            namespace: namespace.clone(),
            protected_namespace: None,
            requires_human: false,
        };
        if tier == KubectlCommandTier::Read {
            return result;
        }
        if let Some(reason) = always_human_reason {
            result.requires_human = true;
            result.reason = reason.to_string();
        }
        let Some(protected) = &protected_namespace else {
            return result;
        };
        result.protected_namespace = Some(protected.clone());
        if tier == KubectlCommandTier::SafeWrite {
            result.tier = KubectlCommandTier::RiskyWrite;
            result.reason = format!("{}, but it changes the protected namespace {protected}, so a human must approve it", result.reason);
        } else {
            result.reason = format!(
                "{}; it changes the protected namespace {protected}, which always needs a human",
                result.reason
            );
        }
        result
    };

    let kind_list = targets.kinds.join(",");
    let written_kind_list = targets.raw_kinds.join(",");

    if OBJECT_VERBS.contains(&verb) {
        if let Some(kind) = targets
            .kinds
            .iter()
            .find(|kind| CREDENTIAL_KINDS.contains(&kind.as_str()))
        {
            return deny(format!("kubectl {verb} on Secret objects is never allowed for OneUptime AI: it never reads, changes or deletes Secrets, whose values would otherwise reach the model and the job record (describe the workload that uses the Secret instead)"), &format!("{verb} {kind}"));
        }
    }

    if verb == "create" {
        if subcommand == "token" {
            return deny("kubectl create token mints a credential and prints it; OneUptime AI never handles credentials".to_string(), "create token");
        }
        if normalize_kind(subcommand) == "secret" {
            return deny("kubectl create secret is never allowed for OneUptime AI: it would put credential values in the command, the approval card and the job record (OneUptime AI never handles credentials)".to_string(), "create secret");
        }
        let denied_create_kind = create_kind
            .filter(|kind| DENIED_CREATE_KINDS.contains(kind))
            .map(str::to_string)
            .or_else(|| {
                Some(normalize_kind(subcommand)).filter(|kind| RBAC_KINDS.contains(&kind.as_str()))
            });
        if let Some(denied) = denied_create_kind {
            return deny(format!("kubectl create {subcommand} is never allowed for OneUptime AI: roles, role bindings and ServiceAccounts decide who may do what in the cluster, and creating one is a privilege grant, not a fix (a human makes RBAC changes)"), &format!("create {denied}"));
        }
        let Some(create_kind) = create_kind else {
            let shown = if raw_subcommand.is_empty() {
                "(missing subcommand)"
            } else {
                raw_subcommand
            };
            let plugin = if raw_subcommand.is_empty() {
                "<name>"
            } else {
                raw_subcommand
            };
            return deny(format!("kubectl create {shown} is not a kubectl create subcommand OneUptime AI may run (for a word it does not know, kubectl would look for a kubectl-create-{plugin} plugin on the Runner and run it)"), &format!("create {subcommand}"));
        };
        if IMAGE_WORKLOAD_CREATE_KINDS.contains(&create_kind) {
            return deny(format!("kubectl create {create_kind} starts a new workload running the image named in its --image flag (kubectl requires one): a new program in the cluster, not a fix. OneUptime AI changes existing workloads (set image, rollout undo) and re-runs an existing CronJob with kubectl create job NAME --from=cronjob/NAME"), &format!("create {create_kind}"));
        }
        if create_kind == "job" {
            if parsed.has("image") {
                return deny("kubectl create job --image runs an arbitrary image in the cluster; OneUptime AI only re-runs an existing CronJob: kubectl create job NAME --from=cronjob/NAME".to_string(), "create job");
            }
            let from = match parsed.values("from") {
                [from] => from.as_str(),
                _ => "",
            };
            let is_cron_job_ref = match from.split_once('/') {
                Some((kind, name)) => {
                    !kind.is_empty()
                        && builtin_kind(kind) == Some("cronjob")
                        && !name.is_empty()
                        && !name.contains('/')
                }
                None => false,
            };
            if !is_cron_job_ref {
                return deny("kubectl create job may only re-run an existing CronJob: kubectl create job NAME --from=cronjob/NAME".to_string(), "create job");
            }
            if parsed.positionals.len() > 3 {
                return deny("kubectl create job --from=cronjob/NAME takes one job NAME and no command (the CronJob's own spec runs)".to_string(), "create job");
            }
        }
    }

    if verb == "set" {
        if matches!(subcommand, "serviceaccount" | "sa") {
            return deny("kubectl set serviceaccount is never allowed for OneUptime AI: it changes the identity a workload's pods run as, and with it every permission and Secret they can reach".to_string(), "set serviceaccount");
        }
        if subcommand == "subject" {
            return deny("kubectl set subject is never allowed for OneUptime AI: adding users, groups or ServiceAccounts to a role binding is a privilege grant, not a fix".to_string(), "set subject");
        }
        if !SET_SUBCOMMANDS.contains(&subcommand) {
            let shown = if raw_subcommand.is_empty() {
                "(missing subcommand)"
            } else {
                raw_subcommand
            };
            return deny(
                format!("kubectl set {shown} is not allowed"),
                &format!("set {subcommand}"),
            );
        }
        if subcommand == "env"
            && parsed.values("from").iter().any(|from| {
                CREDENTIAL_KINDS
                    .contains(&normalize_kind(from.split('/').next().unwrap_or_default()).as_str())
            })
        {
            return deny("kubectl set env --from=secret/... wires a Secret's keys into the workload's environment; OneUptime AI never attaches Secrets to workloads (set plain values, or --from=configmap/...)".to_string(), "set env");
        }
    }

    if READ_VERBS.contains(&verb) {
        return allowed(
            KubectlCommandTier::Read,
            format!("kubectl {verb} only reads the cluster"),
            verb,
        );
    }
    if verb == "cluster-info" {
        if subcommand == "dump" {
            return deny("kubectl cluster-info dump exports the whole cluster; inspect specific resources instead".to_string(), "cluster-info dump");
        }
        return allowed(
            KubectlCommandTier::Read,
            "kubectl cluster-info only reads the cluster".to_string(),
            verb,
        );
    }
    if verb == "auth" {
        if matches!(subcommand, "can-i" | "whoami") {
            return allowed(
                KubectlCommandTier::Read,
                format!("kubectl auth {subcommand} only reads the cluster"),
                &format!("auth {subcommand}"),
            );
        }
        let shown = if subcommand.is_empty() {
            "(missing subcommand)"
        } else {
            subcommand
        };
        return deny(
            format!("kubectl auth {shown} is not allowed"),
            &format!("auth {subcommand}"),
        );
    }
    if verb == "rollout" && matches!(subcommand, "status" | "history") {
        return allowed(
            KubectlCommandTier::Read,
            format!("kubectl rollout {subcommand} only reads the cluster"),
            &format!("rollout {subcommand}"),
        );
    }

    // --overrides replaces the object kubectl generates with whatever its
    // JSON describes.
    if let Some(flag) = OBJECT_OVERRIDE_FLAGS.iter().find(|flag| parsed.has(flag)) {
        let label = if SUBCOMMAND_VERBS.contains(&verb) {
            format!("{verb} {subcommand}")
        } else {
            verb.to_string()
        };
        return deny(format!("kubectl {label} with --{flag} is never allowed for OneUptime AI: --overrides (merged as --override-type says) replaces the object kubectl expose generates with whatever its JSON describes, of any kind and in any namespace (a ClusterRoleBinding, a PriorityClass, a Job running any image), so the command no longer says what it creates (write the Service kubectl expose makes with its own flags: --port, --target-port, --name, --type, --protocol)"), &label);
    }
    if has_all_namespaces {
        let label = if verb == "rollout" {
            format!("rollout {subcommand}")
        } else {
            verb.to_string()
        };
        return deny(
            format!("kubectl {label} across all namespaces is not allowed"),
            &label,
        );
    }

    let cluster_role_aggregation_key = (verb == "label" && targets.has("clusterrole"))
        .then(|| {
            label_keys(verb, &parsed.positionals)
                .into_iter()
                .find(|key| is_rbac_aggregation_key(key))
        })
        .flatten();

    if OBJECT_VERBS.contains(&verb) {
        for kind in &targets.kinds {
            if RESOURCE_CATEGORIES.contains(&kind.as_str()) {
                return deny(format!("kubectl {verb} on the resource category \"{kind}\" is never allowed for OneUptime AI: kubectl expands a category into every kind in it (api-extensions alone covers CRDs, APIServices and admission webhooks), so name the kind instead"), &format!("{verb} {kind}"));
            }
            // A delete of these is judged below, by NEVER_DELETE_KINDS.
            if verb == "delete" {
                continue;
            }
            if RBAC_KINDS.contains(&kind.as_str()) {
                if let Some(key) = &cluster_role_aggregation_key {
                    return deny(format!("kubectl {verb} of {key} on a ClusterRole is never allowed for OneUptime AI: it merges the role's rules into admin/edit/view and so grants them to everyone bound to those, a privilege grant, not a fix"), &format!("{verb} clusterrole"));
                }
                return deny(format!("kubectl {verb} on {kind} objects is never allowed for OneUptime AI: roles and role bindings decide who may do what in the cluster, and changing them is a privilege grant, not a fix (a human makes RBAC changes)"), &format!("{verb} {kind}"));
            }
            if ADMISSION_AND_API_EXTENSION_KINDS.contains(&kind.as_str()) {
                return deny(format!("kubectl {verb} on {kind} objects is never allowed for OneUptime AI: admission webhooks and policies, APIServices and CRDs decide what the API server admits and serves for the whole cluster, and changing one can switch a cluster control off as surely as deleting it (a human makes that change)"), &format!("{verb} {kind}"));
            }
        }
    }

    if matches!(verb, "label" | "annotate") && targets.has("namespace") {
        if let Some(key) = label_keys(verb, &parsed.positionals)
            .into_iter()
            .find(|key| is_pod_security_key(key))
        {
            return deny(format!("kubectl {verb} of {key} on a namespace is never allowed for OneUptime AI: pod-security.kubernetes.io keys are Pod Security Admission's controls, which decide whether privileged pods may run there"), &format!("{verb} namespace"));
        }
    }

    if verb != "delete"
        && targets
            .raw_kinds
            .iter()
            .any(|raw| builtin_kind(raw) == Some("namespace"))
        && (has_selector || has_all || targets.named_count == 0)
    {
        let how = if has_selector || has_all {
            "by a selector or --all"
        } else {
            "without naming any"
        };
        return deny(format!("kubectl {verb} of Namespace objects {how} is never allowed for OneUptime AI: it can change kube-system's Namespace object (or another protected one) without naming it, so name each Namespace object (namespace/NAME)"), &format!("{verb} namespace"));
    }

    if verb == "rollout" {
        let rollout_verb = format!("rollout {subcommand}");
        if !matches!(subcommand, "restart" | "undo" | "pause" | "resume") {
            let shown = if subcommand.is_empty() {
                "(missing subcommand)"
            } else {
                subcommand
            };
            return deny(
                format!("kubectl rollout {shown} is not allowed"),
                &rollout_verb,
            );
        }
        let (tier, reason) = if has_selector || has_all {
            (KubectlCommandTier::RiskyWrite, format!("kubectl {rollout_verb} with a selector or --all touches many workloads at once"))
        } else if targets.named_count == 0 {
            let every = if kind_list.is_empty() {
                "workload"
            } else {
                kind_list.as_str()
            };
            (KubectlCommandTier::RiskyWrite, format!("kubectl {rollout_verb} names no workload, and kubectl reads a bare kind as every {every} in the namespace (name one: TYPE/NAME)"))
        } else if !targets.is_one_named_object() {
            (
                KubectlCommandTier::RiskyWrite,
                format!("kubectl {rollout_verb} names several workloads at once"),
            )
        } else if !targets.every_builtin_kind_in(ROLLOUT_SAFE_KINDS) {
            (KubectlCommandTier::RiskyWrite, format!("kubectl {rollout_verb} on {written_kind_list} is not a Deployment, StatefulSet or DaemonSet rollout"))
        } else {
            (KubectlCommandTier::SafeWrite, format!("kubectl {rollout_verb} of one named workload is a controller-managed, reversible change"))
        };
        return allowed(tier, reason, &rollout_verb);
    }

    if verb == "delete" {
        if has_all {
            return deny("kubectl delete --all is not allowed".to_string(), "delete");
        }
        if parsed.positionals.len() < 2 {
            return deny(
                "kubectl delete needs a resource kind and name".to_string(),
                "delete",
            );
        }
        if let Some(kind) = targets
            .kinds
            .iter()
            .find(|kind| NEVER_DELETE_KINDS.contains(&kind.as_str()))
        {
            return deny(
                format!("deleting {kind} objects is never allowed for OneUptime AI"),
                &format!("delete {kind}"),
            );
        }
        let verb_label = format!("delete {kind_list}");
        if targets.named_count == 0 && !has_selector {
            return deny("kubectl delete needs the name of the object to delete (or a selector, which needs approval)".to_string(), &verb_label);
        }
        if !has_selector
            && !has_force
            && targets.is_one_named_object()
            && targets.every_builtin_kind_in(SAFE_DELETE_KINDS)
        {
            return allowed(
                KubectlCommandTier::SafeWrite,
                "deleting one named pod is a bounded change: its controller recreates it"
                    .to_string(),
                &verb_label,
            );
        }
        let reason = if has_force {
            "force-deleting skips graceful termination".to_string()
        } else if has_selector {
            "deleting by selector can remove many objects at once".to_string()
        } else if targets.named_count > 1 {
            "deleting several objects at once".to_string()
        } else if targets.has("job") {
            "a deleted Job is gone for good: no controller recreates it".to_string()
        } else {
            format!("deleting {written_kind_list} objects changes what is deployed")
        };
        return allowed(KubectlCommandTier::RiskyWrite, reason, &verb_label);
    }

    if verb == "scale" {
        if has_all || has_selector {
            return allowed(
                KubectlCommandTier::RiskyWrite,
                "kubectl scale with a selector or --all touches many objects at once".to_string(),
                verb,
            );
        }
        let replicas = parsed.values("replicas");
        if replicas.is_empty() {
            return deny("kubectl scale needs --replicas".to_string(), verb);
        }
        if !targets.is_one_named_object() {
            return allowed(
                KubectlCommandTier::RiskyWrite,
                "kubectl scale names several workloads (or none) at once".to_string(),
                verb,
            );
        }
        if !targets.every_builtin_kind_in(SCALE_SAFE_KINDS) {
            return allowed(KubectlCommandTier::RiskyWrite, format!("kubectl scale of {written_kind_list} is not a safe change (only a Deployment, StatefulSet or ReplicaSet is)"), verb);
        }
        for value in replicas {
            let count = js_trim(value);
            if count.is_empty() || !count.bytes().all(|b| b.is_ascii_digit()) {
                return allowed(
                    KubectlCommandTier::RiskyWrite,
                    format!(
                        "--replicas={value} is not a replica count kubectl scale can apply safely"
                    ),
                    verb,
                );
            }
            if count.bytes().all(|b| b == b'0') {
                return allowed(KubectlCommandTier::RiskyWrite, "scaling to zero replicas stops the workload: an outage, not a reversible nudge".to_string(), verb);
            }
        }
        return allowed(
            KubectlCommandTier::SafeWrite,
            "kubectl scale of one named workload to a non-zero count is a reversible change"
                .to_string(),
            verb,
        );
    }

    if matches!(verb, "cordon" | "uncordon") {
        if has_all || has_selector {
            return allowed(
                KubectlCommandTier::RiskyWrite,
                format!("kubectl {verb} with a selector or --all touches many nodes at once"),
                verb,
            );
        }
        let nodes = parsed.positionals.get(1..).unwrap_or_default();
        if nodes.len() != 1 || !names_only_nodes(nodes) {
            return allowed(KubectlCommandTier::RiskyWrite, format!("kubectl {verb} of anything but one named node touches several nodes (or none) at once"), verb);
        }
        return allowed(
            KubectlCommandTier::SafeWrite,
            format!("kubectl {verb} of one node is a reversible change"),
            verb,
        );
    }

    if matches!(verb, "label" | "annotate") {
        let keys = label_keys(verb, &parsed.positionals);
        if has_all || has_selector {
            return allowed(
                KubectlCommandTier::RiskyWrite,
                format!("kubectl {verb} with a selector or --all touches many objects at once"),
                verb,
            );
        }
        if !targets.is_one_named_object() {
            return allowed(
                KubectlCommandTier::RiskyWrite,
                format!("kubectl {verb} names several objects (or none) at once"),
                verb,
            );
        }
        let (plural, singular) = if verb == "label" {
            ("labels", "label")
        } else {
            ("annotations", "annotation")
        };
        if !targets.every_builtin_kind_in(LABEL_SAFE_KINDS) {
            return allowed(KubectlCommandTier::RiskyWrite, format!("{plural} on {written_kind_list} can steer admission, scheduling, identity or traffic (only a pod or workload is a safe target)"), verb);
        }
        if let Some(key) = keys.iter().find(|key| is_reserved_key(key)) {
            return allowed(KubectlCommandTier::RiskyWrite, format!("{key} is a key Kubernetes or a cluster controller acts on, not a plain {singular}"), verb);
        }
        return allowed(
            KubectlCommandTier::SafeWrite,
            format!("kubectl {verb} of one named pod or workload is a reversible change"),
            verb,
        );
    }

    if verb == "patch" {
        let patch_types = read_patch_types(parsed.values("type"));
        for body in parsed.values("p").iter().chain(parsed.values("patch")) {
            if let Some(problem) = find_patch_body_problem(body, &patch_types) {
                return deny(problem, "patch");
            }
        }
    }

    if RISKY_WRITE_VERBS.contains(&verb) {
        let verb_label = if matches!(verb, "set" | "create") {
            format!("{verb} {subcommand}")
        } else {
            verb.to_string()
        };
        return allowed(KubectlCommandTier::RiskyWrite, format!("kubectl {verb_label} can change what is deployed or affect many pods, so a human must approve it"), &verb_label);
    }

    deny(format!("kubectl {verb} is not a command OneUptime AI may run (for a word it does not know, kubectl would look for a kubectl-{verb} plugin on the Runner and run it)"), verb)
}

/// `CLUSTER_SCOPED_KINDS`: the kinds of `CLUSTER_SCOPED_KIND_GROUPS`.
fn cluster_scoped_kinds() -> Vec<&'static str> {
    CLUSTER_SCOPED_KIND_GROUPS
        .iter()
        .map(|(kind, _)| *kind)
        .collect()
}
