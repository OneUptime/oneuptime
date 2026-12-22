//! Where an AI kubectl write may land, as Node's `KubectlWriteScope`
//! (`packages/Common/Utils/AiRemediation/KubectlWriteScope.ts`) judges it
//! for the Runner: the objects the write changes, read the way kubectl reads
//! the argv (`resolveTargets`: every flag's arity from Node's tables, and a
//! flag it does not know refused rather than guessed); the namespaces it
//! sets (`resolveNamespaces`); and whether the Runner's namespaces, its own
//! namespace and its node switch let it run, every refusal in Node's words
//! (`getRefusal`, `describeForRunner`).

use crate::kubectl_policy::{
    js_trim, normalize_kubectl_flag_name, reads_objects_then_pairs, KubectlCommandTier,
    KubectlPolicyResult,
};

const KUBECTL_ALLOW_NODE_OPERATIONS_ENV: &str = "ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS";
const KUBECTL_WRITE_NAMESPACES_ENV: &str = "ONEUPTIME_KUBECTL_WRITE_NAMESPACES";
const RUNNER_POD_NAMESPACE_ENV: &str = "ONEUPTIME_RUNNER_POD_NAMESPACE";

/// Verbs that change nodes (`NODE_VERBS`).
const NODE_VERBS: &[&str] = &["cordon", "uncordon", "drain", "taint"];

/// Verbs whose words name objects (`OBJECT_VERBS`).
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

/// Verbs that create a namespaced object from the one they name
/// (`CREATES_NAMESPACED_OBJECT_VERBS`).
const CREATES_NAMESPACED_OBJECT_VERBS: &[&str] = &["expose", "autoscale"];

/// What a `kubectl create` subcommand creates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CreateScope {
    /// A Namespace object, judged by its name.
    NamespaceObject,
    /// A cluster-scoped object of this kind.
    ClusterScoped(&'static str),
    /// An object in the namespace the argv sets.
    Namespaced,
}

/// What `kubectl create SUBCOMMAND` creates (`CREATE_SUBCOMMAND_SCOPES`,
/// with `CREATE_CLUSTER_SCOPED_KINDS` for the cluster-scoped ones).
const CREATE_SUBCOMMAND_SCOPES: &[(&str, CreateScope)] = &[
    ("namespace", CreateScope::NamespaceObject),
    ("ns", CreateScope::NamespaceObject),
    ("priorityclass", CreateScope::ClusterScoped("priorityclass")),
    ("pc", CreateScope::ClusterScoped("priorityclass")),
    ("clusterrole", CreateScope::ClusterScoped("clusterrole")),
    (
        "clusterrolebinding",
        CreateScope::ClusterScoped("clusterrolebinding"),
    ),
    ("quota", CreateScope::Namespaced),
    ("resourcequota", CreateScope::Namespaced),
    ("secret", CreateScope::Namespaced),
    ("configmap", CreateScope::Namespaced),
    ("cm", CreateScope::Namespaced),
    ("serviceaccount", CreateScope::Namespaced),
    ("sa", CreateScope::Namespaced),
    ("service", CreateScope::Namespaced),
    ("svc", CreateScope::Namespaced),
    ("deployment", CreateScope::Namespaced),
    ("deploy", CreateScope::Namespaced),
    ("role", CreateScope::Namespaced),
    ("rolebinding", CreateScope::Namespaced),
    ("poddisruptionbudget", CreateScope::Namespaced),
    ("pdb", CreateScope::Namespaced),
    ("job", CreateScope::Namespaced),
    ("cronjob", CreateScope::Namespaced),
    ("cj", CreateScope::Namespaced),
    ("ingress", CreateScope::Namespaced),
    ("ing", CreateScope::Namespaced),
    ("token", CreateScope::Namespaced),
];

/// The built-in cluster-scoped kinds: kind, API group, plural and short
/// names (`BUILTIN_CLUSTER_SCOPED_KINDS`).
const BUILTIN_CLUSTER_SCOPED_KINDS: &[(&str, &str, &str, &[&str])] = &[
    ("node", "", "nodes", &["no"]),
    ("namespace", "", "namespaces", &["ns"]),
    ("persistentvolume", "", "persistentvolumes", &["pv"]),
    ("componentstatus", "", "componentstatuses", &["cs"]),
    ("storageclass", "storage.k8s.io", "storageclasses", &["sc"]),
    ("csidriver", "storage.k8s.io", "csidrivers", &[]),
    ("csinode", "storage.k8s.io", "csinodes", &[]),
    (
        "volumeattachment",
        "storage.k8s.io",
        "volumeattachments",
        &[],
    ),
    (
        "volumeattributesclass",
        "storage.k8s.io",
        "volumeattributesclasses",
        &["vac"],
    ),
    (
        "storageversionmigration",
        "storagemigration.k8s.io",
        "storageversionmigrations",
        &[],
    ),
    (
        "customresourcedefinition",
        "apiextensions.k8s.io",
        "customresourcedefinitions",
        &["crd", "crds"],
    ),
    ("apiservice", "apiregistration.k8s.io", "apiservices", &[]),
    (
        "mutatingwebhookconfiguration",
        "admissionregistration.k8s.io",
        "mutatingwebhookconfigurations",
        &[],
    ),
    (
        "validatingwebhookconfiguration",
        "admissionregistration.k8s.io",
        "validatingwebhookconfigurations",
        &[],
    ),
    (
        "validatingadmissionpolicy",
        "admissionregistration.k8s.io",
        "validatingadmissionpolicies",
        &[],
    ),
    (
        "validatingadmissionpolicybinding",
        "admissionregistration.k8s.io",
        "validatingadmissionpolicybindings",
        &[],
    ),
    (
        "mutatingadmissionpolicy",
        "admissionregistration.k8s.io",
        "mutatingadmissionpolicies",
        &[],
    ),
    (
        "mutatingadmissionpolicybinding",
        "admissionregistration.k8s.io",
        "mutatingadmissionpolicybindings",
        &[],
    ),
    (
        "clusterrole",
        "rbac.authorization.k8s.io",
        "clusterroles",
        &[],
    ),
    (
        "clusterrolebinding",
        "rbac.authorization.k8s.io",
        "clusterrolebindings",
        &[],
    ),
    ("tokenreview", "authentication.k8s.io", "tokenreviews", &[]),
    (
        "selfsubjectreview",
        "authentication.k8s.io",
        "selfsubjectreviews",
        &[],
    ),
    (
        "subjectaccessreview",
        "authorization.k8s.io",
        "subjectaccessreviews",
        &[],
    ),
    (
        "selfsubjectaccessreview",
        "authorization.k8s.io",
        "selfsubjectaccessreviews",
        &[],
    ),
    (
        "selfsubjectrulesreview",
        "authorization.k8s.io",
        "selfsubjectrulesreviews",
        &[],
    ),
    (
        "priorityclass",
        "scheduling.k8s.io",
        "priorityclasses",
        &["pc"],
    ),
    ("ingressclass", "networking.k8s.io", "ingressclasses", &[]),
    ("ipaddress", "networking.k8s.io", "ipaddresses", &["ip"]),
    ("servicecidr", "networking.k8s.io", "servicecidrs", &[]),
    ("runtimeclass", "node.k8s.io", "runtimeclasses", &[]),
    (
        "certificatesigningrequest",
        "certificates.k8s.io",
        "certificatesigningrequests",
        &["csr"],
    ),
    (
        "clustertrustbundle",
        "certificates.k8s.io",
        "clustertrustbundles",
        &[],
    ),
    (
        "flowschema",
        "flowcontrol.apiserver.k8s.io",
        "flowschemas",
        &[],
    ),
    (
        "prioritylevelconfiguration",
        "flowcontrol.apiserver.k8s.io",
        "prioritylevelconfigurations",
        &[],
    ),
    (
        "storageversion",
        "internal.apiserver.k8s.io",
        "storageversions",
        &[],
    ),
    ("deviceclass", "resource.k8s.io", "deviceclasses", &[]),
    (
        "devicetaintrule",
        "resource.k8s.io",
        "devicetaintrules",
        &[],
    ),
    ("resourceslice", "resource.k8s.io", "resourceslices", &[]),
    (
        "resourcepoolstatusrequest",
        "resource.k8s.io",
        "resourcepoolstatusrequests",
        &[],
    ),
];

/// Long flags that never take the next word (`NON_CONSUMING_LONG_FLAGS`)
/// and those that always do (`VALUE_LONG_FLAGS`).
const NON_CONSUMING_LONG_FLAGS: &[&str] = &[
    "match-server-version",
    "allow-missing-template-keys",
    "show-labels",
    "show-kind",
    "show-managed-fields",
    "no-headers",
    "server-print",
    "ignore-not-found",
    "output-watch-events",
    "all-namespaces",
    "all",
    "watch",
    "watch-only",
    "follow",
    "previous",
    "timestamps",
    "all-containers",
    "all-pods",
    "ignore-errors",
    "insecure-skip-tls-verify-backend",
    "show-events",
    "sum",
    "use-protocol-buffers",
    "show-capacity",
    "cached",
    "namespaced",
    "client",
    "list",
    "quiet",
    "force",
    "now",
    "wait",
    "ignore-daemonsets",
    "delete-emptydir-data",
    "delete-local-data",
    "disable-eviction",
    "overwrite",
    "local",
    "record",
    "save-config",
    "append-hash",
    "global-default",
    "windows-line-endings",
    "cascade",
    "dry-run",
    "validate",
];

const VALUE_LONG_FLAGS: &[&str] = &[
    "namespace",
    "request-timeout",
    "output",
    "label-columns",
    "sort-by",
    "chunk-size",
    "subresource",
    "selector",
    "labels",
    "field-selector",
    "container",
    "since",
    "since-time",
    "tail",
    "limit-bytes",
    "max-log-requests",
    "pod-running-timeout",
    "patch",
    "prefix",
    "containers",
    "for",
    "types",
    "api-group",
    "categories",
    "verbs",
    "api-version",
    "revision",
    "to-revision",
    "timeout",
    "field-manager",
    "replicas",
    "current-replicas",
    "resource-version",
    "grace-period",
    "pod-selector",
    "skip-wait-for-delete-timeout",
    "type",
    "image",
    "env",
    "from",
    "keys",
    "limits",
    "requests",
    "restart",
    "schedule",
    "port",
    "target-port",
    "protocol",
    "name",
    "external-ip",
    "cluster-ip",
    "load-balancer-ip",
    "overrides",
    "override-type",
    "session-affinity",
    "min",
    "max",
    "cpu",
    "cpu-percent",
    "from-literal",
    "resource",
    "resource-name",
    "verb",
    "non-resource-url",
    "aggregation-rule",
    "role",
    "clusterrole",
    "group",
    "serviceaccount",
    "hard",
    "scopes",
    "min-available",
    "max-unavailable",
    "value",
    "description",
    "preemption-policy",
    "class",
    "rule",
    "annotation",
    "default-backend",
    "tcp",
    "node-port",
    "clusterip",
    "docker-server",
    "docker-username",
    "docker-password",
    "docker-email",
];

/// Short flags that take no value (`BOOLEAN_SHORT_FLAGS`).
const BOOLEAN_SHORT_FLAGS: &[char] = &['A', 'w', 'q'];

/// Short flags that take a value (`VALUE_SHORT_FLAGS`).
const VALUE_SHORT_FLAGS: &[char] = &['n', 'o', 'L', 'l', 'c', 'p', 'e', 'r'];

/// Flags whose arity depends on the verb (`VERB_FLAG_ARITY_OVERRIDES`).
const VERB_FLAG_ARITY_OVERRIDES: &[(&str, &str, KubectlFlagArity)] = &[
    ("logs", "p", KubectlFlagArity::None),
    ("logs", "prefix", KubectlFlagArity::None),
    ("top", "containers", KubectlFlagArity::None),
    ("explain", "recursive", KubectlFlagArity::None),
];

/// Flags that replace the object a command creates (`OBJECT_REPLACING_FLAGS`).
const OBJECT_REPLACING_FLAGS: &[&str] = &["overrides", "override-type"];

const FIX_PUT_THE_NAMESPACE_FIRST: &str =
    "Put the namespace first so it cannot be misread: kubectl -n <namespace> ...";
const FIX_NAME_THE_OBJECTS: &str = "Name the objects right after the verb (TYPE NAME or TYPE/NAME) and give each flag its value with \"=\" (--selector=app=web).";
const FIX_LEAVE_OUT_OVERRIDES: &str = "Leave out --overrides and --override-type, so kubectl creates only the object the command itself describes.";
const FIX_NAME_EACH_NAMESPACE_OBJECT: &str = "Name each Namespace object.";
const FIX_NAME_ONE_NAMESPACE: &str = "Name one namespace with -n <namespace>.";
const FIX_NAME_THE_NAMESPACE: &str = "Name the namespace with -n <namespace>.";
const FIX_NAME_THE_TARGET_NAMESPACE: &str = "Name the target namespace with -n <namespace>.";

/// Whether a flag takes the next word as its value, to the write scope
/// (`FlagArity`: "value" or "none").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KubectlFlagArity {
    Value,
    None,
}

/// `getFlagArity`: a flag's arity for a verb, or `None` for a flag the
/// write scope does not know.
pub fn get_flag_arity(name: &str, verb: Option<&str>) -> Option<KubectlFlagArity> {
    if let Some((_, _, arity)) = VERB_FLAG_ARITY_OVERRIDES
        .iter()
        .find(|(overridden, flag, _)| Some(*overridden) == verb && *flag == name)
    {
        return Some(*arity);
    }
    let letter = |set: &[char]| {
        let mut letters = name.chars();
        matches!((letters.next(), letters.next()), (Some(letter), None) if set.contains(&letter))
    };
    if letter(BOOLEAN_SHORT_FLAGS) || NON_CONSUMING_LONG_FLAGS.contains(&name) {
        return Some(KubectlFlagArity::None);
    }
    (letter(VALUE_SHORT_FLAGS) || VALUE_LONG_FLAGS.contains(&name))
        .then_some(KubectlFlagArity::Value)
}

/// `describeUnknownFlag`.
fn describe_unknown_flag(flag: &str) -> String {
    format!("\"{flag}\" is a flag the write scope does not know, so whether it takes the next word as its value cannot be told")
}

/// `describeObjectReplacingFlag`.
fn describe_object_replacing_flag(flag: &str) -> String {
    format!("\"{flag}\" lets kubectl create whatever object its value describes instead of the one the command names — of any kind, in any namespace — so what the command changes cannot be read from it")
}

/// The words of an argv, read past its flags (`PositionalsReading`).
struct PositionalsReading {
    positionals: Vec<String>,
    /// Why the words cannot be told for certain.
    uncertainty: Option<String>,
    /// The first flag that replaces the object the command creates, as
    /// written.
    object_replacing_flag: Option<String>,
}

/// `readPositionals`: the argv's words, each flag given the arity Node's
/// tables give it; at a flag they do not know, the reading stops.
fn read_positionals(args: &[String]) -> PositionalsReading {
    let mut reading = PositionalsReading {
        positionals: Vec::new(),
        uncertainty: None,
        object_replacing_flag: None,
    };
    let mut verb: Option<String> = None;
    let mut after_double_dash = false;
    let mut index = 0;
    while index < args.len() {
        let token = args[index].as_str();
        index += 1;
        if after_double_dash || !token.starts_with('-') || token == "-" {
            reading.positionals.push(token.to_string());
            verb.get_or_insert_with(|| token.to_lowercase());
            continue;
        }
        if token == "--" {
            after_double_dash = true;
            continue;
        }
        if let Some(body) = token.strip_prefix("--") {
            let (written, inline) = match body.split_once('=') {
                Some((written, _)) => (written, true),
                None => (body, false),
            };
            let name = normalize_kubectl_flag_name(written);
            let Some(arity) = get_flag_arity(&name, verb.as_deref()) else {
                reading.uncertainty = Some(describe_unknown_flag(token));
                return reading;
            };
            if reading.object_replacing_flag.is_none()
                && OBJECT_REPLACING_FLAGS.contains(&name.as_str())
            {
                reading.object_replacing_flag = Some(format!("--{written}"));
            }
            if !inline && arity == KubectlFlagArity::Value {
                index += 1;
            }
            continue;
        }
        // "-abc": a cluster of short flags.
        let mut rest = &token[1..];
        while let Some(letter) = rest.chars().next() {
            let Some(arity) = get_flag_arity(&letter.to_string(), verb.as_deref()) else {
                reading.uncertainty = Some(describe_unknown_flag(&format!("-{letter}")));
                return reading;
            };
            let after = &rest[letter.len_utf8()..];
            // "-n=web": the value is inline.
            if after.starts_with('=') {
                break;
            }
            if arity == KubectlFlagArity::None {
                rest = after;
                continue;
            }
            // "-n web": the value is the next word ("-nweb" holds its own).
            if after.is_empty() {
                index += 1;
            }
            break;
        }
    }
    reading
}

/// `objectTokens`: the words that name the objects a verb changes.
fn object_tokens(verb: &str, positionals: &[String]) -> Vec<String> {
    if verb == "delete" {
        return positionals.get(1..).unwrap_or_default().to_vec();
    }
    let start = if matches!(verb, "rollout" | "set") {
        2
    } else {
        1
    };
    let words = positionals.get(start..).unwrap_or_default();
    let subcommand = positionals
        .get(1)
        .map_or(String::new(), |word| word.to_lowercase());
    // "set selector TYPE NAME EXPRESSION": the last word is the selector.
    if verb == "set" && subcommand == "selector" {
        return words[..words.len().saturating_sub(1)].to_vec();
    }
    if !reads_objects_then_pairs(verb, &subcommand) {
        return words.to_vec();
    }
    words
        .iter()
        .take_while(|token| !token.contains('=') && !token.ends_with('-'))
        .cloned()
        .collect()
}

/// An object a write names (`ObjectReference`): its kind as written, and
/// its name unless the kind is named bare.
struct ObjectReference {
    raw_kind: String,
    name: Option<String>,
}

/// `readObjectReferences`: `TYPE/NAME ...`, or `TYPE[,TYPE...] [NAME...]`,
/// as kubectl reads them; or why that cannot be told.
fn read_object_references(tokens: &[String]) -> Result<Vec<ObjectReference>, String> {
    let mut references = Vec::new();
    let mut kinds: Vec<&str> = Vec::new();
    let mut names: Vec<&str> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if let Some((kind, name)) = token.split_once('/') {
            references.push(ObjectReference {
                raw_kind: kind.to_string(),
                name: Some(name.to_string()),
            });
        } else if index == 0 {
            kinds = token.split(',').collect();
        } else if kinds.is_empty() {
            return Err(format!(
                "\"{token}\" follows \"{}\", and kubectl does not accept a separate name after TYPE/NAME",
                tokens[0]
            ));
        } else {
            names.push(token);
        }
    }
    for kind in kinds {
        if names.is_empty() {
            references.push(ObjectReference {
                raw_kind: kind.to_string(),
                name: None,
            });
        }
        for name in &names {
            references.push(ObjectReference {
                raw_kind: kind.to_string(),
                name: Some((*name).to_string()),
            });
        }
    }
    Ok(references)
}

/// A built-in cluster-scoped kind a spelling names: its kind, its API group
/// and whether the spelling is a short name (`CLUSTER_SCOPED_KIND_NAMES`).
fn cluster_scoped_name(spelling: &str) -> Option<(&'static str, &'static str, bool)> {
    BUILTIN_CLUSTER_SCOPED_KINDS
        .iter()
        .find_map(|(kind, group, plural, short_names)| {
            if spelling == *kind || spelling == *plural {
                Some((*kind, *group, false))
            } else {
                short_names
                    .contains(&spelling)
                    .then_some((*kind, *group, true))
            }
        })
}

/// `API_VERSION_SEGMENT`: `v1`, `v2beta1`, `v1alpha3`.
fn is_api_version_segment(segment: &str) -> bool {
    let Some(rest) = segment.strip_prefix('v') else {
        return false;
    };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let level = &rest[digits..];
    let level_digits = level
        .strip_prefix("alpha")
        .or_else(|| level.strip_prefix("beta"))
        .unwrap_or(level);
    digits > 0
        && (level.is_empty()
            || (level_digits.len() < level.len()
                && !level_digits.is_empty()
                && level_digits.bytes().all(|b| b.is_ascii_digit())))
}

/// `writtenGroupNamesKindGroup`: whether the group written after a kind
/// names the kind's own group (or, where kubectl matches a prefix, begins
/// it).
fn written_group_names_kind_group(written: &str, group: &str, prefix_matches: bool) -> bool {
    written.is_empty()
        || written == group
        || (prefix_matches && !group.is_empty() && group.starts_with(written))
}

/// `getClusterScopedKind` (`clusterScopedKindOf`): the built-in
/// cluster-scoped kind a written kind names (`TYPE`, `TYPE.GROUP`,
/// `TYPE.VERSION.GROUP`, any case), as kubectl resolves it.
pub fn get_cluster_scoped_kind(raw_kind: &str) -> Option<&'static str> {
    let lower = js_trim(raw_kind).to_lowercase();
    let (head, qualifier) = match lower.split_once('.') {
        Some((head, qualifier)) => (head, Some(qualifier)),
        None => (lower.as_str(), None),
    };
    let (kind, group, is_short_name) = cluster_scoped_name(head)?;
    let Some(qualifier) = qualifier else {
        return Some(kind);
    };
    if let Some((version, versioned_group)) = qualifier.split_once('.') {
        // "no.v1.": a short name with an empty group.
        if is_short_name && versioned_group.is_empty() {
            return Some(kind);
        }
        if (version.is_empty() || is_api_version_segment(version))
            && written_group_names_kind_group(
                versioned_group,
                group,
                is_short_name || version.is_empty(),
            )
        {
            return Some(kind);
        }
    }
    written_group_names_kind_group(qualifier, group, true).then_some(kind)
}

/// What a write changes (`KubectlWriteTargets`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KubectlWriteTargets {
    /// The verb, as the write scope reads it.
    pub verb: String,
    /// Why what the write changes cannot be told for certain.
    pub uncertainty: Option<String>,
    /// How to write the command so it can be.
    pub uncertainty_fix: String,
    pub touches_nodes: bool,
    /// The Namespace objects it names, by name.
    pub namespace_objects: Vec<String>,
    /// Whether it changes Namespace objects without naming them.
    pub unnamed_namespace_objects: bool,
    /// The other cluster-scoped kinds it changes.
    pub cluster_scoped_kinds: Vec<String>,
    /// Whether it changes objects in the namespace the argv sets.
    pub namespaced: bool,
}

/// `KubectlWriteScope.resolveTargets`: what a write changes.
pub fn resolve_targets(args: &[String]) -> KubectlWriteTargets {
    let mut targets = KubectlWriteTargets::default();
    let reading = read_positionals(args);
    if let Some(uncertainty) = reading.uncertainty {
        targets.uncertainty = Some(uncertainty);
        targets.uncertainty_fix = FIX_NAME_THE_OBJECTS.to_string();
        return targets;
    }
    let positionals = reading.positionals;
    let verb = positionals
        .first()
        .map_or(String::new(), |word| word.to_lowercase());
    targets.verb = verb.clone();
    let verb = verb.as_str();

    if let Some(flag) = reading.object_replacing_flag {
        targets.uncertainty = Some(describe_object_replacing_flag(&flag));
        targets.uncertainty_fix = FIX_LEAVE_OUT_OVERRIDES.to_string();
        return targets;
    }
    if NODE_VERBS.contains(&verb) {
        targets.touches_nodes = true;
        return targets;
    }
    if verb == "create" {
        // kubectl matches the subcommand case-sensitively.
        let subcommand = positionals.get(1).map_or("", String::as_str);
        let Some((_, scope)) = CREATE_SUBCOMMAND_SCOPES
            .iter()
            .find(|(known, _)| *known == subcommand)
        else {
            targets.uncertainty = Some(format!(
                "\"create {subcommand}\" is not a kubectl create subcommand the write scope knows"
            ));
            targets.uncertainty_fix = FIX_NAME_THE_OBJECTS.to_string();
            return targets;
        };
        match scope {
            CreateScope::NamespaceObject => {
                let name = js_trim(positionals.get(2).map_or("", String::as_str)).to_lowercase();
                if name.is_empty() {
                    targets.unnamed_namespace_objects = true;
                } else {
                    targets.namespace_objects.push(name);
                }
            }
            CreateScope::ClusterScoped(kind) => {
                targets.cluster_scoped_kinds.push((*kind).to_string())
            }
            CreateScope::Namespaced => targets.namespaced = true,
        }
        return targets;
    }
    // Any other verb changes objects in a namespace.
    if !OBJECT_VERBS.contains(&verb) {
        targets.namespaced = true;
        return targets;
    }
    let references = match read_object_references(&object_tokens(verb, &positionals)) {
        Ok(references) => references,
        Err(uncertainty) => {
            targets.uncertainty = Some(uncertainty);
            targets.uncertainty_fix = FIX_NAME_THE_OBJECTS.to_string();
            return targets;
        }
    };
    // No object named: kubectl acts on the namespace's objects (or reads
    // them from a selector); expose and autoscale create one there.
    if references.is_empty() || CREATES_NAMESPACED_OBJECT_VERBS.contains(&verb) {
        targets.namespaced = true;
    }
    for reference in references {
        match get_cluster_scoped_kind(&reference.raw_kind) {
            None => targets.namespaced = true,
            Some("node") => targets.touches_nodes = true,
            Some("namespace") => {
                let name = js_trim(reference.name.as_deref().unwrap_or_default()).to_lowercase();
                if name.is_empty() {
                    targets.unnamed_namespace_objects = true;
                } else if !targets.namespace_objects.contains(&name) {
                    targets.namespace_objects.push(name);
                }
            }
            Some(kind) => {
                if !targets
                    .cluster_scoped_kinds
                    .iter()
                    .any(|known| known == kind)
                {
                    targets.cluster_scoped_kinds.push(kind.to_string());
                }
            }
        }
    }
    targets
}

/// `isFlagToken`: a token kubectl reads as a flag (`-1` and `-5s` are
/// values).
fn is_flag_token(token: &str) -> bool {
    let negative_number = token
        .strip_prefix('-')
        .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
    token.starts_with('-') && token != "-" && token != "--" && !negative_number
}

/// A long flag's name and its inline value, if it is one.
fn long_flag(token: &str) -> Option<(String, Option<&str>)> {
    let body = token.strip_prefix("--")?;
    let (name, value) = match body.split_once('=') {
        Some((name, value)) => (name, Some(value)),
        None => (body, None),
    };
    Some((normalize_kubectl_flag_name(name), value))
}

/// `readsAllNamespaces`: whether the token switches `--all-namespaces` on
/// (`-A` alone or in a cluster of boolean letters), unless written
/// `=false`.
fn reads_all_namespaces(token: &str) -> bool {
    if !is_flag_token(token) {
        return false;
    }
    if let Some((name, value)) = long_flag(token) {
        return name == "all-namespaces"
            && js_trim(value.unwrap_or_default()).to_lowercase() != "false";
    }
    let body = &token[1..];
    for (at, letter) in body.char_indices() {
        let rest = &body[at + letter.len_utf8()..];
        if letter == 'A' {
            return match rest.strip_prefix('=') {
                Some(value) => js_trim(value).to_lowercase() != "false",
                None => true,
            };
        }
        if BOOLEAN_SHORT_FLAGS.contains(&letter) {
            continue;
        }
        if VALUE_SHORT_FLAGS.contains(&letter) || letter == '=' {
            return false;
        }
        // A letter this reader does not know: assume the worst.
        return rest.contains('A');
    }
    false
}

/// Where a namespace flag's value is (`NamespaceFlag`).
enum NamespaceFlag {
    Inline(String),
    Next,
    Uncertain,
}

/// `readNamespaceFlag`: whether the token sets the namespace, and where its
/// value is.
fn read_namespace_flag(token: &str) -> Option<NamespaceFlag> {
    if !is_flag_token(token) {
        return None;
    }
    if let Some((name, value)) = long_flag(token) {
        return (name == "namespace").then(|| match value {
            Some(value) => NamespaceFlag::Inline(value.to_string()),
            None => NamespaceFlag::Next,
        });
    }
    let body = &token[1..];
    for (at, letter) in body.char_indices() {
        let rest = &body[at + letter.len_utf8()..];
        if letter == 'n' {
            let value = rest.strip_prefix('=').unwrap_or(rest);
            return Some(match (rest.is_empty(), value) {
                (true, _) => NamespaceFlag::Next,
                (false, value) => NamespaceFlag::Inline(value.to_string()),
            });
        }
        if BOOLEAN_SHORT_FLAGS.contains(&letter) {
            continue;
        }
        if VALUE_SHORT_FLAGS.contains(&letter) || letter == '=' {
            return None;
        }
        // A letter the write scope does not know: its arity decides
        // whether `n` counts.
        return rest.contains('n').then_some(NamespaceFlag::Uncertain);
    }
    None
}

/// `mayTakeNextToken`: whether the token, read as a flag, could take the
/// next token as its value (false only when that is certain).
fn may_take_next_token(token: &str) -> bool {
    if !is_flag_token(token) {
        return false;
    }
    if let Some((name, value)) = long_flag(token) {
        return value.is_none() && !NON_CONSUMING_LONG_FLAGS.contains(&name.as_str());
    }
    let body = &token[1..];
    for (at, letter) in body.char_indices() {
        if letter == '=' {
            return false;
        }
        if BOOLEAN_SHORT_FLAGS.contains(&letter) {
            continue;
        }
        if VALUE_SHORT_FLAGS.contains(&letter) {
            // An inline value ("-lapp=web", "-nweb") leaves nothing to take.
            return at + letter.len_utf8() >= body.len();
        }
        return true;
    }
    false
}

/// The namespaces an argv sets, read the way kubectl reads them, or why
/// that cannot be told for certain (`KubectlNamespaceResolution`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KubectlNamespaceResolution {
    /// The namespaces, as written.
    pub namespaces: Vec<String>,
    /// Whether it sets `--all-namespaces`.
    pub all_namespaces: bool,
    pub ambiguity: Option<String>,
}

/// `KubectlWriteScope.resolveNamespaces`.
pub fn resolve_namespaces(args: &[String]) -> KubectlNamespaceResolution {
    let mut resolution = KubectlNamespaceResolution::default();
    let mut previous_may_take = false;
    let mut after_double_dash = false;
    let mut index = 0;
    while index < args.len() {
        let token = args[index].as_str();
        let flag = read_namespace_flag(token);
        index += 1;
        if after_double_dash {
            if flag.is_some() {
                resolution.ambiguity = Some(format!(
                    "\"{token}\" comes after \"--\", where kubectl does not read it as a flag"
                ));
                return resolution;
            }
            continue;
        }
        if token == "--" {
            after_double_dash = true;
            continue;
        }
        // Counted even when the token might be the previous flag's value:
        // assuming "every namespace" can only ever cost a refusal.
        if reads_all_namespaces(token) {
            resolution.all_namespaces = true;
        }
        let Some(flag) = flag else {
            previous_may_take = may_take_next_token(token);
            continue;
        };
        if previous_may_take {
            resolution.ambiguity = Some(format!(
                "\"{token}\" follows \"{}\", which may take it as its own value",
                args[index - 2]
            ));
            return resolution;
        }
        match flag {
            NamespaceFlag::Uncertain => {
                resolution.ambiguity = Some(format!(
                    "\"{token}\" combines \"n\" with a short flag the write scope does not know"
                ));
                return resolution;
            }
            NamespaceFlag::Inline(value) => resolution.namespaces.push(value),
            NamespaceFlag::Next => {
                // The value is the next token, whatever it is.
                let Some(value) = args.get(index) else {
                    resolution.ambiguity = Some(format!("\"{token}\" has no namespace after it"));
                    return resolution;
                };
                resolution.namespaces.push(value.clone());
                index += 1;
            }
        }
        previous_may_take = false;
    }
    resolution
}

/// Why the write scope refuses a write (`KubectlWriteScopeRefusalCode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KubectlWriteScopeRefusalCode {
    NodeOperations,
    ObjectsUncertain,
    NamespaceUncertain,
    VerbMismatch,
    UnnamedNamespaceObjects,
    ClusterScoped,
    AllNamespaces,
    NoNamespace,
    OwnNamespace,
    OutsideScope,
}

impl KubectlWriteScopeRefusalCode {
    /// The code, as Node spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NodeOperations => "node_operations",
            Self::ObjectsUncertain => "objects_uncertain",
            Self::NamespaceUncertain => "namespace_uncertain",
            Self::VerbMismatch => "verb_mismatch",
            Self::UnnamedNamespaceObjects => "unnamed_namespace_objects",
            Self::ClusterScoped => "cluster_scoped",
            Self::AllNamespaces => "all_namespaces",
            Self::NoNamespace => "no_namespace",
            Self::OwnNamespace => "own_namespace",
            Self::OutsideScope => "outside_scope",
        }
    }
}

/// Where the namespace a refusal names came from
/// (`KubectlWriteScopeNamespaceSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KubectlWriteScopeNamespaceSource {
    /// A Namespace object's own name.
    NamespaceObject,
    /// `-n` / `--namespace`.
    NamespaceFlag,
    /// No namespace written: the one kubectl falls back to.
    DefaultNamespace,
}

impl KubectlWriteScopeNamespaceSource {
    /// The source, as Node spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NamespaceObject => "namespace_object",
            Self::NamespaceFlag => "namespace_flag",
            Self::DefaultNamespace => "default_namespace",
        }
    }
}

/// Node's `KubectlWriteScopeRefusal`: why, and in which words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KubectlWriteScopeRefusal {
    pub code: KubectlWriteScopeRefusalCode,
    pub display_command: String,
    /// The Runner's write namespaces, normalized.
    pub write_namespaces: Vec<String>,
    /// The Runner's own namespace, normalized ("" when unknown).
    pub pod_namespace: String,
    pub namespace: Option<String>,
    pub namespace_source: Option<KubectlWriteScopeNamespaceSource>,
    pub uncertainty: Option<String>,
    pub cluster_scoped_kinds: Vec<String>,
    /// The verb as the write scope reads it, and as the policy did, on a
    /// verb mismatch.
    pub read_verb: String,
    pub policy_verb: String,
    /// How to write the command so it is not refused ("" when nothing
    /// would).
    pub fix: String,
    /// The refusal, in Node's words.
    pub reason: String,
}

impl KubectlWriteScopeRefusal {
    fn new(code: KubectlWriteScopeRefusalCode, scope: &RunnerScope<'_>) -> Self {
        Self {
            code,
            display_command: scope.display_command.to_string(),
            write_namespaces: scope.write_namespaces.clone(),
            pod_namespace: scope.pod_namespace.clone(),
            namespace: None,
            namespace_source: None,
            uncertainty: None,
            cluster_scoped_kinds: Vec::new(),
            read_verb: String::new(),
            policy_verb: String::new(),
            fix: String::new(),
            reason: String::new(),
        }
    }

    /// The refusal with its words.
    fn described(mut self) -> Option<Self> {
        self.reason = describe_for_runner(&self);
        Some(self)
    }
}

/// What a write scope refusal is judged against.
struct RunnerScope<'a> {
    display_command: &'a str,
    write_namespaces: Vec<String>,
    pod_namespace: String,
}

/// What `get_refusal` judges (`KubectlWriteScopeInput`).
#[derive(Debug, Clone, Copy)]
pub struct KubectlWriteScopeInput<'a> {
    /// The command, as the kubectl policy judged it.
    pub command: &'a KubectlPolicyResult,
    /// The namespaces this Runner may change (empty: every one).
    pub write_namespaces: &'a [String],
    /// The namespace this Runner runs in, which it never changes.
    pub pod_namespace: Option<&'a str>,
    /// Whether this Runner allows node operations.
    pub allow_node_operations: bool,
    /// Whether the command runs with the job's Kubernetes credential, whose
    /// kubeconfig names no namespace (a write without `-n` lands in
    /// "default"); otherwise it runs in the pod's own namespace.
    pub uses_credential: bool,
}

/// `normalizeNamespace`.
fn normalize_namespace(value: &str) -> String {
    js_trim(value).to_lowercase()
}

/// `describeRunnerScope`.
fn describe_runner_scope(write_namespaces: &[String], pod_namespace: &str) -> String {
    let mut parts = Vec::new();
    if !write_namespaces.is_empty() {
        let listed: Vec<String> = write_namespaces
            .iter()
            .map(|namespace| format!("\"{namespace}\""))
            .collect();
        parts.push(format!("This Runner only lets OneUptime AI change {} ({KUBECTL_WRITE_NAMESPACES_ENV}, from aiAccess.remediation.namespaces on the Kubernetes agent chart).", listed.join(", ")));
    }
    if !pod_namespace.is_empty() {
        parts.push(format!(
            "It never changes its own namespace \"{pod_namespace}\" ({RUNNER_POD_NAMESPACE_ENV})."
        ));
    }
    parts.push("Reads are not restricted.".to_string());
    parts.join(" ")
}

/// `withFix`.
fn with_fix(sentence: String, fix: &str) -> String {
    if fix.is_empty() {
        sentence
    } else {
        format!("{sentence} {fix}")
    }
}

/// `describeForRunner`: a refusal in the Runner's words.
fn describe_for_runner(refusal: &KubectlWriteScopeRefusal) -> String {
    use KubectlWriteScopeRefusalCode as Code;
    let command = &refusal.display_command;
    let scope = describe_runner_scope(&refusal.write_namespaces, &refusal.pod_namespace);
    let target = refusal.namespace.as_deref().unwrap_or_default();
    let uncertainty = refusal.uncertainty.as_deref().unwrap_or_default();
    let from_flag =
        refusal.namespace_source == Some(KubectlWriteScopeNamespaceSource::NamespaceFlag);
    let from_object =
        refusal.namespace_source == Some(KubectlWriteScopeNamespaceSource::NamespaceObject);
    let lands = if from_flag {
        format!("would change namespace \"{target}\"")
    } else {
        format!("names no namespace, so kubectl would run it in \"{target}\"")
    };
    let fix = refusal.fix.as_str();
    match refusal.code {
        Code::NodeOperations => {
            let what = match &refusal.uncertainty {
                None => format!("\"{command}\" is a node operation (cordon, uncordon, drain, taint, or a change to a Node object)"),
                Some(uncertainty) => format!("this Runner cannot tell for certain whether \"{command}\" changes a node ({uncertainty})"),
            };
            with_fix(format!("{what}, and this Runner does not allow AI-composed node operations ({KUBECTL_ALLOW_NODE_OPERATIONS_ENV})."), fix)
        }
        Code::NamespaceUncertain => with_fix(format!("this Runner cannot tell for certain which namespace \"{command}\" changes ({uncertainty}). {scope}"), fix),
        Code::ObjectsUncertain => with_fix(format!("this Runner cannot tell for certain which objects \"{command}\" changes ({uncertainty}). {scope}"), fix),
        Code::VerbMismatch => format!("this Runner reads the verb of \"{command}\" as \"{}\", but the kubectl policy read \"{}\", so it cannot tell for certain what the command changes. {scope}", refusal.read_verb, refusal.policy_verb),
        Code::UnnamedNamespaceObjects => {
            let which = if refusal.pod_namespace.is_empty() {
                "outside the namespaces it lets OneUptime AI change".to_string()
            } else {
                format!("\"{}\", the namespace it runs in", refusal.pod_namespace)
            };
            with_fix(format!("\"{command}\" would change Namespace objects without naming them (a selector, --all or no name at all), so this Runner cannot tell whether one of them is {which}. {scope}"), fix)
        }
        Code::ClusterScoped => format!("\"{command}\" changes {} objects, which are cluster-scoped: they live outside every namespace, so outside the namespaces this Runner lets OneUptime AI change, whatever -n says. {scope}", refusal.cluster_scoped_kinds.join(", ")),
        Code::AllNamespaces => with_fix(format!("\"{command}\" would change every namespace, including ones this Runner may not change. {scope}"), fix),
        Code::NoNamespace => with_fix(format!("\"{command}\" names no namespace and this Runner cannot tell which one it would change. {scope}"), fix),
        Code::OwnNamespace if from_object => format!("\"{command}\" would change the Namespace object \"{target}\" — the namespace this Runner itself runs in; a change there could reconfigure the Kubernetes agent or this Runner, so OneUptime AI never makes one. {scope}"),
        Code::OwnNamespace => with_fix(format!("\"{command}\" {lands}, the namespace this Runner itself runs in — a change there could scale away or reconfigure the Kubernetes agent or this Runner, so OneUptime AI never makes one. {scope}"), fix),
        Code::OutsideScope if from_object => format!("\"{command}\" would change the Namespace object \"{target}\", which is outside the namespaces this Runner lets OneUptime AI change (a Namespace object is judged by its name; -n does not apply to it). {scope}"),
        Code::OutsideScope => with_fix(format!("\"{command}\" {lands}, which is outside the namespaces this Runner lets OneUptime AI change. {scope}"), fix),
    }
}

/// `KubectlWriteScope.getRefusal`: why this Runner may not run a write
/// where it would land, or `None` when it may (a read always may).
pub fn get_refusal(input: &KubectlWriteScopeInput<'_>) -> Option<KubectlWriteScopeRefusal> {
    use KubectlWriteScopeRefusal as Refusal;
    use KubectlWriteScopeRefusalCode as Code;
    let command = input.command;
    if command.tier == KubectlCommandTier::Read {
        return None;
    }
    let scope = RunnerScope {
        display_command: &command.display_command,
        write_namespaces: input
            .write_namespaces
            .iter()
            .map(|namespace| normalize_namespace(namespace))
            .filter(|namespace| !namespace.is_empty())
            .collect(),
        pod_namespace: normalize_namespace(input.pod_namespace.unwrap_or_default()),
    };
    let write_namespaces = &scope.write_namespaces;
    let pod_namespace = scope.pod_namespace.as_str();
    let has_scope = !write_namespaces.is_empty() || !pod_namespace.is_empty();
    if input.allow_node_operations && !has_scope {
        return None;
    }

    let targets = resolve_targets(&command.args);
    // Without node operations, a write that might change a node is
    // refused, scope or not.
    if !input.allow_node_operations && (targets.touches_nodes || targets.uncertainty.is_some()) {
        let fix = if targets.uncertainty.is_some() {
            targets.uncertainty_fix.clone()
        } else {
            String::new()
        };
        return Refusal {
            uncertainty: targets.uncertainty.clone(),
            fix,
            ..Refusal::new(Code::NodeOperations, &scope)
        }
        .described();
    }
    if !has_scope {
        return None;
    }
    if let Some(uncertainty) = targets.uncertainty {
        // A namespace that cannot be read is the likelier mistake, and its
        // fix the simpler one.
        if let Some(ambiguity) = resolve_namespaces(&command.args).ambiguity {
            return Refusal {
                uncertainty: Some(ambiguity),
                fix: FIX_PUT_THE_NAMESPACE_FIRST.to_string(),
                ..Refusal::new(Code::NamespaceUncertain, &scope)
            }
            .described();
        }
        return Refusal {
            uncertainty: Some(uncertainty),
            fix: targets.uncertainty_fix,
            ..Refusal::new(Code::ObjectsUncertain, &scope)
        }
        .described();
    }

    let policy_verb = command
        .verb
        .split(' ')
        .next()
        .unwrap_or_default()
        .to_lowercase();
    if !policy_verb.is_empty() && policy_verb != targets.verb {
        return Refusal {
            read_verb: targets.verb,
            policy_verb,
            ..Refusal::new(Code::VerbMismatch, &scope)
        }
        .described();
    }
    if targets.unnamed_namespace_objects {
        return Refusal {
            fix: FIX_NAME_EACH_NAMESPACE_OBJECT.to_string(),
            ..Refusal::new(Code::UnnamedNamespaceObjects, &scope)
        }
        .described();
    }
    for name in &targets.namespace_objects {
        let code = if !pod_namespace.is_empty() && name == pod_namespace {
            Code::OwnNamespace
        } else if !write_namespaces.is_empty() && !write_namespaces.contains(name) {
            Code::OutsideScope
        } else {
            continue;
        };
        return Refusal {
            namespace: Some(name.clone()),
            namespace_source: Some(KubectlWriteScopeNamespaceSource::NamespaceObject),
            ..Refusal::new(code, &scope)
        }
        .described();
    }
    if !targets.cluster_scoped_kinds.is_empty() && !write_namespaces.is_empty() {
        return Refusal {
            cluster_scoped_kinds: targets.cluster_scoped_kinds.clone(),
            ..Refusal::new(Code::ClusterScoped, &scope)
        }
        .described();
    }
    if !targets.namespaced {
        return None;
    }

    let resolution = resolve_namespaces(&command.args);
    if let Some(ambiguity) = resolution.ambiguity {
        return Refusal {
            uncertainty: Some(ambiguity),
            fix: FIX_PUT_THE_NAMESPACE_FIRST.to_string(),
            ..Refusal::new(Code::NamespaceUncertain, &scope)
        }
        .described();
    }
    if resolution.all_namespaces {
        return Refusal {
            fix: FIX_NAME_ONE_NAMESPACE.to_string(),
            ..Refusal::new(Code::AllNamespaces, &scope)
        }
        .described();
    }
    // No -n: kubectl uses the kubeconfig's namespace, "default" for the
    // credential's and the pod's own in the cluster.
    let explicit = !resolution.namespaces.is_empty();
    let (source, fix, namespaces) = if explicit {
        (
            KubectlWriteScopeNamespaceSource::NamespaceFlag,
            "",
            resolution
                .namespaces
                .iter()
                .map(|namespace| normalize_namespace(namespace))
                .collect(),
        )
    } else {
        let fallback = if input.uses_credential {
            "default"
        } else {
            pod_namespace
        };
        (
            KubectlWriteScopeNamespaceSource::DefaultNamespace,
            FIX_NAME_THE_TARGET_NAMESPACE,
            vec![fallback.to_string()],
        )
    };
    for target in namespaces {
        let code = if target.is_empty() {
            return Refusal {
                fix: FIX_NAME_THE_NAMESPACE.to_string(),
                ..Refusal::new(Code::NoNamespace, &scope)
            }
            .described();
        } else if !pod_namespace.is_empty() && target == pod_namespace {
            Code::OwnNamespace
        } else if !write_namespaces.is_empty() && !write_namespaces.contains(&target) {
            Code::OutsideScope
        } else {
            continue;
        };
        return Refusal {
            namespace: Some(target),
            namespace_source: Some(source),
            fix: fix.to_string(),
            ..Refusal::new(code, &scope)
        }
        .described();
    }
    None
}
