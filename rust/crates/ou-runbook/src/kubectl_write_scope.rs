//! Where an AI kubectl write may land, as Node's `KubectlWriteScope`
//! (`packages/Common/Utils/AiRemediation/KubectlWriteScope.ts`) decides it
//! for the Runner: the namespaces the argv sets, read the way kubectl reads
//! them (`resolveNamespaces`); Namespace objects judged by their names, and
//! other cluster-scoped objects refused under a namespace list; every
//! refusal in Node's words (`describeForRunner`).
//!
//! Not as Node: the objects a write names are read from the type that
//! comes first after the verb (or each `TYPE/NAME`), with the flags Node's
//! tables give a value to skipped; Node's full reading of every flag's
//! arity (`resolveTargets`, which refuses a flag it does not know) is not
//! ported. Where the two differ this reading refuses more, never less: a
//! name that happens to spell a cluster-scoped type is taken for one.

/// Short flags that take no value (`BOOLEAN_SHORT_FLAGS`).
const BOOLEAN_SHORT_FLAGS: &[char] = &['A', 'w', 'q'];

/// Short flags that take a value (`VALUE_SHORT_FLAGS`).
const VALUE_SHORT_FLAGS: &[char] = &['n', 'o', 'L', 'l', 'c', 'p', 'e', 'r'];

/// Long flags that never take the next token as their value
/// (`NON_CONSUMING_LONG_FLAGS`).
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

/// Long flags that always take a value (`VALUE_LONG_FLAGS`).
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

/// Every spelling of a built-in cluster-scoped type and the type it names
/// (`KubectlWriteScope.clusterScopedKindSpellings`).
const CLUSTER_SCOPED_KINDS: &[(&str, &str)] = &[
    ("node", "node"),
    ("nodes", "node"),
    ("no", "node"),
    ("namespace", "namespace"),
    ("namespaces", "namespace"),
    ("ns", "namespace"),
    ("persistentvolume", "persistentvolume"),
    ("persistentvolumes", "persistentvolume"),
    ("pv", "persistentvolume"),
    ("componentstatus", "componentstatus"),
    ("componentstatuses", "componentstatus"),
    ("cs", "componentstatus"),
    ("storageclass", "storageclass"),
    ("storageclasses", "storageclass"),
    ("sc", "storageclass"),
    ("csidriver", "csidriver"),
    ("csidrivers", "csidriver"),
    ("csinode", "csinode"),
    ("csinodes", "csinode"),
    ("volumeattachment", "volumeattachment"),
    ("volumeattachments", "volumeattachment"),
    ("volumeattributesclass", "volumeattributesclass"),
    ("volumeattributesclasses", "volumeattributesclass"),
    ("vac", "volumeattributesclass"),
    ("storageversionmigration", "storageversionmigration"),
    ("storageversionmigrations", "storageversionmigration"),
    ("customresourcedefinition", "customresourcedefinition"),
    ("customresourcedefinitions", "customresourcedefinition"),
    ("crd", "customresourcedefinition"),
    ("crds", "customresourcedefinition"),
    ("apiservice", "apiservice"),
    ("apiservices", "apiservice"),
    (
        "mutatingwebhookconfiguration",
        "mutatingwebhookconfiguration",
    ),
    (
        "mutatingwebhookconfigurations",
        "mutatingwebhookconfiguration",
    ),
    (
        "validatingwebhookconfiguration",
        "validatingwebhookconfiguration",
    ),
    (
        "validatingwebhookconfigurations",
        "validatingwebhookconfiguration",
    ),
    ("validatingadmissionpolicy", "validatingadmissionpolicy"),
    ("validatingadmissionpolicies", "validatingadmissionpolicy"),
    (
        "validatingadmissionpolicybinding",
        "validatingadmissionpolicybinding",
    ),
    (
        "validatingadmissionpolicybindings",
        "validatingadmissionpolicybinding",
    ),
    ("mutatingadmissionpolicy", "mutatingadmissionpolicy"),
    ("mutatingadmissionpolicies", "mutatingadmissionpolicy"),
    (
        "mutatingadmissionpolicybinding",
        "mutatingadmissionpolicybinding",
    ),
    (
        "mutatingadmissionpolicybindings",
        "mutatingadmissionpolicybinding",
    ),
    ("clusterrole", "clusterrole"),
    ("clusterroles", "clusterrole"),
    ("clusterrolebinding", "clusterrolebinding"),
    ("clusterrolebindings", "clusterrolebinding"),
    ("tokenreview", "tokenreview"),
    ("tokenreviews", "tokenreview"),
    ("selfsubjectreview", "selfsubjectreview"),
    ("selfsubjectreviews", "selfsubjectreview"),
    ("subjectaccessreview", "subjectaccessreview"),
    ("subjectaccessreviews", "subjectaccessreview"),
    ("selfsubjectaccessreview", "selfsubjectaccessreview"),
    ("selfsubjectaccessreviews", "selfsubjectaccessreview"),
    ("selfsubjectrulesreview", "selfsubjectrulesreview"),
    ("selfsubjectrulesreviews", "selfsubjectrulesreview"),
    ("priorityclass", "priorityclass"),
    ("priorityclasses", "priorityclass"),
    ("pc", "priorityclass"),
    ("ingressclass", "ingressclass"),
    ("ingressclasses", "ingressclass"),
    ("ipaddress", "ipaddress"),
    ("ipaddresses", "ipaddress"),
    ("ip", "ipaddress"),
    ("servicecidr", "servicecidr"),
    ("servicecidrs", "servicecidr"),
    ("runtimeclass", "runtimeclass"),
    ("runtimeclasses", "runtimeclass"),
    ("certificatesigningrequest", "certificatesigningrequest"),
    ("certificatesigningrequests", "certificatesigningrequest"),
    ("csr", "certificatesigningrequest"),
    ("clustertrustbundle", "clustertrustbundle"),
    ("clustertrustbundles", "clustertrustbundle"),
    ("flowschema", "flowschema"),
    ("flowschemas", "flowschema"),
    ("prioritylevelconfiguration", "prioritylevelconfiguration"),
    ("prioritylevelconfigurations", "prioritylevelconfiguration"),
    ("storageversion", "storageversion"),
    ("storageversions", "storageversion"),
    ("deviceclass", "deviceclass"),
    ("deviceclasses", "deviceclass"),
    ("devicetaintrule", "devicetaintrule"),
    ("devicetaintrules", "devicetaintrule"),
    ("resourceslice", "resourceslice"),
    ("resourceslices", "resourceslice"),
    ("resourcepoolstatusrequest", "resourcepoolstatusrequest"),
    ("resourcepoolstatusrequests", "resourcepoolstatusrequest"),
];

const FIX_PUT_THE_NAMESPACE_FIRST: &str =
    "Put the namespace first so it cannot be misread: kubectl -n <namespace> ...";
const FIX_NAME_EACH_NAMESPACE_OBJECT: &str = "Name each Namespace object.";
const FIX_NAME_ONE_NAMESPACE: &str = "Name one namespace with -n <namespace>.";
const FIX_NAME_THE_NAMESPACE: &str = "Name the namespace with -n <namespace>.";
const FIX_NAME_THE_TARGET_NAMESPACE: &str = "Name the target namespace with -n <namespace>.";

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
    Some((name.replace('_', "-"), value))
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
            && value.unwrap_or_default().trim().to_lowercase() != "false";
    }
    let body = &token[1..];
    for (at, letter) in body.char_indices() {
        let rest = &body[at + letter.len_utf8()..];
        if letter == 'A' {
            return match rest.strip_prefix('=') {
                Some(value) => value.trim().to_lowercase() != "false",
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
        // A letter the policy does not know: its arity decides whether `n` counts.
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

/// Whether the token is a flag known to take the next token as its value.
fn takes_next_token_as_value(token: &str) -> bool {
    if !is_flag_token(token) {
        return false;
    }
    if let Some((name, value)) = long_flag(token) {
        return value.is_none() && VALUE_LONG_FLAGS.contains(&name.as_str());
    }
    let body = &token[1..];
    for (at, letter) in body.char_indices() {
        if BOOLEAN_SHORT_FLAGS.contains(&letter) {
            continue;
        }
        return VALUE_SHORT_FLAGS.contains(&letter) && at + letter.len_utf8() >= body.len();
    }
    false
}

/// The namespaces an argv sets, read the way kubectl reads them, or why
/// that cannot be told for certain (`KubectlNamespaceResolution`).
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct NamespaceResolution {
    pub(crate) namespaces: Vec<String>,
    pub(crate) all_namespaces: bool,
    pub(crate) ambiguity: Option<String>,
}

/// `KubectlWriteScope.resolveNamespaces`.
pub(crate) fn resolve_namespaces(args: &[String]) -> NamespaceResolution {
    let mut resolution = NamespaceResolution::default();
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

/// The built-in cluster-scoped type a written type names (`TYPE`,
/// `TYPE.group`, any case), if it names one.
fn cluster_scoped_kind_of(raw: &str) -> Option<&'static str> {
    let lowered = raw.to_lowercase();
    let lookup = |spelling: &str| {
        CLUSTER_SCOPED_KINDS
            .iter()
            .find(|(written, _)| *written == spelling)
            .map(|(_, kind)| *kind)
    };
    lookup(&lowered).or_else(|| lookup(lowered.split('.').next().unwrap_or_default()))
}

/// What a write names, as far as the scope needs it: the cluster-scoped
/// types other than Namespace, the Namespace objects by name, whether it
/// names Namespace objects without naming them, and whether anything it
/// changes lives in a namespace.
#[derive(Debug, Default)]
struct WriteObjects {
    cluster_scoped_kinds: Vec<&'static str>,
    namespace_objects: Vec<String>,
    unnamed_namespace_objects: bool,
    namespaced: bool,
}

/// Whether the flag picks objects rather than naming them: `--all`,
/// `--selector`, or `-l` (alone or after boolean letters).
fn selects_objects(token: &str) -> bool {
    if let Some((name, _)) = long_flag(token) {
        return matches!(name.as_str(), "all" | "selector");
    }
    token[1..]
        .chars()
        .find(|letter| !BOOLEAN_SHORT_FLAGS.contains(letter))
        == Some('l')
}

/// A label or annotation pair (`KEY=VALUE`, or `KEY-` to remove it).
fn is_pair(token: &str) -> bool {
    token.contains('=') || (token.ends_with('-') && token.len() > 1)
}

fn read_write_objects(args: &[String]) -> WriteObjects {
    let mut positionals = Vec::new();
    let mut selects = false;
    let mut skip_value = false;
    for token in args {
        if skip_value {
            skip_value = false;
            continue;
        }
        if token == "--" {
            continue;
        }
        if is_flag_token(token) {
            selects |= selects_objects(token);
            skip_value = takes_next_token_as_value(token);
            continue;
        }
        positionals.push(token.as_str());
    }
    let verb = positionals.first().map(|verb| verb.to_lowercase());
    let mut rest: &[&str] = positionals.get(1..).unwrap_or_default();
    let subcommand = rest
        .first()
        .map(|sub| sub.to_lowercase())
        .unwrap_or_default();
    let verb = verb.unwrap_or_default();
    if matches!(verb.as_str(), "rollout" | "set") {
        rest = rest.get(1..).unwrap_or_default();
    }
    let pairs_follow = matches!(verb.as_str(), "label" | "annotate")
        || (verb == "set" && matches!(subcommand.as_str(), "image" | "env"));
    let objects: Vec<&str> = if pairs_follow {
        rest.iter()
            .copied()
            .take_while(|token| !is_pair(token))
            .collect()
    } else {
        rest.to_vec()
    };

    // Each object as its type and its names.
    let mut typed: Vec<(&str, Vec<String>)> = Vec::new();
    if objects.iter().any(|token| token.contains('/')) {
        for token in &objects {
            let (kind, name) = token.split_once('/').unwrap_or((token, ""));
            typed.push((
                kind,
                (!name.is_empty())
                    .then(|| name.to_string())
                    .into_iter()
                    .collect(),
            ));
        }
    } else if let Some((kind, names)) = objects.split_first() {
        // `create TYPE NAME`: the type comes first after the verb all the same.
        let names = names
            .iter()
            .take(if verb == "create" { 1 } else { usize::MAX });
        typed.push((kind, names.map(|name| name.to_string()).collect()));
    }

    let mut found = WriteObjects {
        namespaced: typed.is_empty(),
        ..WriteObjects::default()
    };
    for (kind, names) in typed {
        match cluster_scoped_kind_of(kind) {
            Some("namespace") => {
                if names.is_empty() || selects {
                    found.unnamed_namespace_objects = true;
                }
                found
                    .namespace_objects
                    .extend(names.iter().map(|name| name.trim().to_lowercase()));
            }
            Some(kind) => {
                if !found.cluster_scoped_kinds.contains(&kind) {
                    found.cluster_scoped_kinds.push(kind);
                }
            }
            None => found.namespaced = true,
        }
    }
    found
}

/// `KubectlPolicy.renderDisplayCommand`: the argv as a shell would read
/// it, after "kubectl".
fn display_command(args: &[String]) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c);
    std::iter::once("kubectl".to_string())
        .chain(args.iter().map(|arg| {
            if !arg.is_empty() && arg.chars().all(safe) {
                arg.clone()
            } else {
                format!("'{}'", arg.replace('\'', "'\\''"))
            }
        }))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Why a write's namespace scope refuses it, in Node's words
/// (`KubectlWriteScope.getRefusal` for a write, `describeForRunner`), or
/// nothing when it may land where it would. `write_namespaces` and
/// `pod_namespace` are the Runner's scope, normalized; `uses_credential`:
/// a write with no `-n` lands in "default" (the credential's kubeconfig
/// names none), else in the pod's own namespace.
pub(crate) fn write_scope_refusal(
    args: &[String],
    write_namespaces: &[String],
    pod_namespace: &str,
    uses_credential: bool,
) -> Option<String> {
    if write_namespaces.is_empty() && pod_namespace.is_empty() {
        return None;
    }
    let command = display_command(args);
    let mut scope = Vec::new();
    if !write_namespaces.is_empty() {
        let listed: Vec<String> = write_namespaces
            .iter()
            .map(|ns| format!("\"{ns}\""))
            .collect();
        scope.push(format!(
            "This Runner only lets OneUptime AI change {} (ONEUPTIME_KUBECTL_WRITE_NAMESPACES, from aiAccess.remediation.namespaces on the Kubernetes agent chart).",
            listed.join(", ")
        ));
    }
    if !pod_namespace.is_empty() {
        scope.push(format!(
            "It never changes its own namespace \"{pod_namespace}\" (ONEUPTIME_RUNNER_POD_NAMESPACE)."
        ));
    }
    scope.push("Reads are not restricted.".to_string());
    let scope = scope.join(" ");
    let with_fix = |sentence: String, fix: &str| match fix {
        "" => sentence,
        fix => format!("{sentence} {fix}"),
    };
    let outside =
        |name: &str| !write_namespaces.is_empty() && !write_namespaces.iter().any(|ns| ns == name);

    let objects = read_write_objects(args);
    if objects.unnamed_namespace_objects {
        let whose = if pod_namespace.is_empty() {
            "outside the namespaces it lets OneUptime AI change".to_string()
        } else {
            format!("\"{pod_namespace}\", the namespace it runs in")
        };
        return Some(with_fix(
            format!("\"{command}\" would change Namespace objects without naming them (a selector, --all or no name at all), so this Runner cannot tell whether one of them is {whose}. {scope}"),
            FIX_NAME_EACH_NAMESPACE_OBJECT,
        ));
    }
    for name in &objects.namespace_objects {
        if !pod_namespace.is_empty() && name == pod_namespace {
            return Some(format!("\"{command}\" would change the Namespace object \"{name}\" — the namespace this Runner itself runs in; a change there could reconfigure the Kubernetes agent or this Runner, so OneUptime AI never makes one. {scope}"));
        }
        if outside(name) {
            return Some(format!("\"{command}\" would change the Namespace object \"{name}\", which is outside the namespaces this Runner lets OneUptime AI change (a Namespace object is judged by its name; -n does not apply to it). {scope}"));
        }
    }
    if !objects.cluster_scoped_kinds.is_empty() && !write_namespaces.is_empty() {
        return Some(format!(
            "\"{command}\" changes {} objects, which are cluster-scoped: they live outside every namespace, so outside the namespaces this Runner lets OneUptime AI change, whatever -n says. {scope}",
            objects.cluster_scoped_kinds.join(", ")
        ));
    }
    if !objects.namespaced {
        return None;
    }

    let resolution = resolve_namespaces(args);
    if let Some(ambiguity) = resolution.ambiguity {
        return Some(with_fix(
            format!("this Runner cannot tell for certain which namespace \"{command}\" changes ({ambiguity}). {scope}"),
            FIX_PUT_THE_NAMESPACE_FIRST,
        ));
    }
    if resolution.all_namespaces {
        return Some(with_fix(
            format!("\"{command}\" would change every namespace, including ones this Runner may not change. {scope}"),
            FIX_NAME_ONE_NAMESPACE,
        ));
    }
    let explicit = !resolution.namespaces.is_empty();
    let default_namespace = if uses_credential {
        "default"
    } else {
        pod_namespace
    };
    let targets: Vec<String> = if explicit {
        resolution
            .namespaces
            .iter()
            .map(|ns| ns.trim().to_lowercase())
            .collect()
    } else {
        vec![default_namespace.to_string()]
    };
    let fix = if explicit {
        ""
    } else {
        FIX_NAME_THE_TARGET_NAMESPACE
    };
    for target in &targets {
        let lands = if explicit {
            format!("would change namespace \"{target}\"")
        } else {
            format!("names no namespace, so kubectl would run it in \"{target}\"")
        };
        if target.is_empty() {
            return Some(with_fix(
                format!("\"{command}\" names no namespace and this Runner cannot tell which one it would change. {scope}"),
                FIX_NAME_THE_NAMESPACE,
            ));
        }
        if !pod_namespace.is_empty() && target == pod_namespace {
            return Some(with_fix(
                format!("\"{command}\" {lands}, the namespace this Runner itself runs in — a change there could scale away or reconfigure the Kubernetes agent or this Runner, so OneUptime AI never makes one. {scope}"),
                fix,
            ));
        }
        if outside(target) {
            return Some(with_fix(
                format!("\"{command}\" {lands}, which is outside the namespaces this Runner lets OneUptime AI change. {scope}"),
                fix,
            ));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An argv, and the namespaces, every-namespace switch and ambiguity
    /// Node reads in it.
    type Reading = (
        Vec<&'static str>,
        Vec<&'static str>,
        bool,
        Option<&'static str>,
    );

    /// Each argv as Node's `KubectlWriteScope.resolveNamespaces` reads it,
    /// run on the same argv.
    #[test]
    fn namespaces_are_read_as_nodes_write_scope_reads_them() {
        let cases: Vec<Reading> = vec![
            (vec!["scale", "d/web", "-n", "a"], vec!["a"], false, None),
            (vec!["scale", "d/web", "-na"], vec!["a"], false, None),
            (vec!["scale", "d/web", "-n=a"], vec!["a"], false, None),
            (
                vec!["scale", "d/web", "--namespace", "a"],
                vec!["a"],
                false,
                None,
            ),
            (
                vec!["scale", "d/web", "--namespace=a"],
                vec!["a"],
                false,
                None,
            ),
            (
                vec!["scale", "d/web", "--namespace_x=a"],
                vec![],
                false,
                None,
            ),
            (vec!["scale", "d/web", "-wqn", "a"], vec!["a"], false, None),
            (
                vec!["scale", "d/web", "-xn", "a"],
                vec![],
                false,
                Some("\"-xn\" combines \"n\" with a short flag the write scope does not know"),
            ),
            (vec!["scale", "d/web", "-on", "a"], vec![], false, None),
            (vec!["scale", "d/web", "-A"], vec![], true, None),
            (vec!["scale", "d/web", "-wA"], vec![], true, None),
            (vec!["scale", "d/web", "-A=false"], vec![], false, None),
            (vec!["scale", "d/web", "-A=true"], vec![], true, None),
            (vec!["scale", "d/web", "-xA"], vec![], true, None),
            (vec!["scale", "d/web", "-oA"], vec![], false, None),
            (
                vec!["scale", "d/web", "--all-namespaces"],
                vec![],
                true,
                None,
            ),
            (
                vec!["scale", "d/web", "--all_namespaces=FALSE"],
                vec![],
                false,
                None,
            ),
            (
                vec!["scale", "d/web", "--selector", "-n", "a"],
                vec![],
                false,
                Some("\"-n\" follows \"--selector\", which may take it as its own value"),
            ),
            (
                vec!["scale", "d/web", "--force", "-n", "a"],
                vec!["a"],
                false,
                None,
            ),
            (
                vec!["scale", "d/web", "--force=x", "-n", "a"],
                vec!["a"],
                false,
                None,
            ),
            (
                vec!["scale", "d/web", "-l", "-n", "a"],
                vec![],
                false,
                Some("\"-n\" follows \"-l\", which may take it as its own value"),
            ),
            (
                vec!["scale", "d/web", "-lx=y", "-n", "a"],
                vec!["a"],
                false,
                None,
            ),
            (
                vec!["scale", "d/web", "-w", "-n", "a"],
                vec!["a"],
                false,
                None,
            ),
            (
                vec!["scale", "d/web", "-x", "-n", "a"],
                vec![],
                false,
                Some("\"-n\" follows \"-x\", which may take it as its own value"),
            ),
            (
                vec!["scale", "d/web", "-l=", "-n", "a"],
                vec!["a"],
                false,
                None,
            ),
            (
                vec!["scale", "d/web", "-1", "-n", "a"],
                vec!["a"],
                false,
                None,
            ),
            (
                vec!["scale", "d/web", "--", "-n", "a"],
                vec![],
                false,
                Some("\"-n\" comes after \"--\", where kubectl does not read it as a flag"),
            ),
            (vec!["scale", "d/web", "--", "x"], vec![], false, None),
            (
                vec!["scale", "d/web", "-n"],
                vec![],
                false,
                Some("\"-n\" has no namespace after it"),
            ),
            (
                vec!["scale", "d/web", "-", "-n", "a"],
                vec!["a"],
                false,
                None,
            ),
        ];
        for (tokens, namespaces, all_namespaces, ambiguity) in cases {
            let args: Vec<String> = tokens.iter().map(|token| token.to_string()).collect();
            assert_eq!(
                resolve_namespaces(&args),
                NamespaceResolution {
                    namespaces: namespaces.iter().map(|ns| ns.to_string()).collect(),
                    all_namespaces,
                    ambiguity: ambiguity.map(str::to_string),
                },
                "{tokens:?}"
            );
        }
    }
}
