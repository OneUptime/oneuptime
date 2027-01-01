//! Kubectl policy evaluation entry point and tier classification.

use super::parsing::*;
use super::*;

struct EvalCtx<'a> {
    args: &'a [String],
    display_command: String,
    namespace: Option<String>,
    protected_namespace: Option<String>,
    always_human_reason: Option<&'static str>,
}

impl<'a> EvalCtx<'a> {
    fn deny(&self, reason: String, verb: &str) -> KubectlPolicyResult {
        KubectlPolicyResult {
            tier: KubectlCommandTier::Denied,
            reason,
            args: self.args.to_vec(),
            verb: verb.to_string(),
            display_command: self.display_command.clone(),
            namespace: None,
            protected_namespace: None,
            requires_human: false,
        }
    }

    fn allowed(
        &self,
        tier: KubectlCommandTier,
        reason: String,
        verb_label: &str,
    ) -> KubectlPolicyResult {
        let mut result = KubectlPolicyResult {
            tier,
            reason,
            args: self.args.to_vec(),
            verb: verb_label.to_string(),
            display_command: self.display_command.clone(),
            namespace: self.namespace.clone(),
            protected_namespace: None,
            requires_human: false,
        };
        if tier == KubectlCommandTier::Read {
            return result;
        }
        if let Some(reason) = self.always_human_reason {
            result.requires_human = true;
            result.reason = reason.to_string();
        }
        let Some(protected) = &self.protected_namespace else {
            return result;
        };
        result.protected_namespace = Some(protected.clone());
        if tier == KubectlCommandTier::SafeWrite {
            result.tier = KubectlCommandTier::RiskyWrite;
            result.reason = format!(
                "{}, but it changes the protected namespace {protected}, so a human must approve it",
                result.reason
            );
        } else {
            result.reason = format!(
                "{}; it changes the protected namespace {protected}, which always needs a human",
                result.reason
            );
        }
        result
    }
}

fn check_create_verb(
    ctx: &EvalCtx<'_>,
    parsed: &ParsedArgs,
    raw_subcommand: &str,
    subcommand: &str,
    create_kind: Option<&'static str>,
) -> Option<KubectlPolicyResult> {
    if subcommand == "token" {
        return Some(ctx.deny("kubectl create token mints a credential and prints it; OneUptime AI never handles credentials".to_string(), "create token"));
    }
    if normalize_kind(subcommand) == "secret" {
        return Some(ctx.deny("kubectl create secret is never allowed for OneUptime AI: it would put credential values in the command, the approval card and the job record (OneUptime AI never handles credentials)".to_string(), "create secret"));
    }
    let denied_create_kind = create_kind
        .filter(|kind| DENIED_CREATE_KINDS.contains(kind))
        .map(str::to_string)
        .or_else(|| {
            Some(normalize_kind(subcommand)).filter(|kind| RBAC_KINDS.contains(&kind.as_str()))
        });
    if let Some(denied) = denied_create_kind {
        return Some(ctx.deny(format!("kubectl create {subcommand} is never allowed for OneUptime AI: roles, role bindings and ServiceAccounts decide who may do what in the cluster, and creating one is a privilege grant, not a fix (a human makes RBAC changes)"), &format!("create {denied}")));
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
        return Some(ctx.deny(format!("kubectl create {shown} is not a kubectl create subcommand OneUptime AI may run (for a word it does not know, kubectl would look for a kubectl-create-{plugin} plugin on the Runner and run it)"), &format!("create {subcommand}")));
    };
    if IMAGE_WORKLOAD_CREATE_KINDS.contains(&create_kind) {
        return Some(ctx.deny(format!("kubectl create {create_kind} starts a new workload running the image named in its --image flag (kubectl requires one): a new program in the cluster, not a fix. OneUptime AI changes existing workloads (set image, rollout undo) and re-runs an existing CronJob with kubectl create job NAME --from=cronjob/NAME"), &format!("create {create_kind}")));
    }
    if create_kind == "job" {
        if parsed.has("image") {
            return Some(ctx.deny("kubectl create job --image runs an arbitrary image in the cluster; OneUptime AI only re-runs an existing CronJob: kubectl create job NAME --from=cronjob/NAME".to_string(), "create job"));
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
            return Some(ctx.deny("kubectl create job may only re-run an existing CronJob: kubectl create job NAME --from=cronjob/NAME".to_string(), "create job"));
        }
        if parsed.positionals.len() > 3 {
            return Some(ctx.deny("kubectl create job --from=cronjob/NAME takes one job NAME and no command (the CronJob's own spec runs)".to_string(), "create job"));
        }
    }
    None
}

fn check_set_verb(
    ctx: &EvalCtx<'_>,
    parsed: &ParsedArgs,
    raw_subcommand: &str,
    subcommand: &str,
) -> Option<KubectlPolicyResult> {
    if matches!(subcommand, "serviceaccount" | "sa") {
        return Some(ctx.deny("kubectl set serviceaccount is never allowed for OneUptime AI: it changes the identity a workload's pods run as, and with it every permission and Secret they can reach".to_string(), "set serviceaccount"));
    }
    if subcommand == "subject" {
        return Some(ctx.deny("kubectl set subject is never allowed for OneUptime AI: adding users, groups or ServiceAccounts to a role binding is a privilege grant, not a fix".to_string(), "set subject"));
    }
    if !SET_SUBCOMMANDS.contains(&subcommand) {
        let shown = if raw_subcommand.is_empty() {
            "(missing subcommand)"
        } else {
            raw_subcommand
        };
        return Some(ctx.deny(
            format!("kubectl set {shown} is not allowed"),
            &format!("set {subcommand}"),
        ));
    }
    if subcommand == "env"
        && parsed.values("from").iter().any(|from| {
            CREDENTIAL_KINDS
                .contains(&normalize_kind(from.split('/').next().unwrap_or_default()).as_str())
        })
    {
        return Some(ctx.deny("kubectl set env --from=secret/... wires a Secret's keys into the workload's environment; OneUptime AI never attaches Secrets to workloads (set plain values, or --from=configmap/...)".to_string(), "set env"));
    }
    None
}

struct WriteEvalInput<'a> {
    ctx: &'a EvalCtx<'a>,
    parsed: &'a ParsedArgs,
    verb: &'a str,
    subcommand: &'a str,
    targets: &'a NamedKinds,
    kind_list: &'a str,
    written_kind_list: &'a str,
    has_all: bool,
    has_selector: bool,
    has_force: bool,
}

fn evaluate_delete_verb(input: &WriteEvalInput<'_>) -> KubectlPolicyResult {
    let WriteEvalInput {
        ctx,
        parsed,
        targets,
        kind_list,
        written_kind_list,
        has_all,
        has_selector,
        has_force,
        ..
    } = *input;
    if has_all {
        return ctx.deny("kubectl delete --all is not allowed".to_string(), "delete");
    }
    if parsed.positionals.len() < 2 {
        return ctx.deny(
            "kubectl delete needs a resource kind and name".to_string(),
            "delete",
        );
    }
    if let Some(kind) = targets
        .kinds
        .iter()
        .find(|kind| NEVER_DELETE_KINDS.contains(&kind.as_str()))
    {
        return ctx.deny(
            format!("deleting {kind} objects is never allowed for OneUptime AI"),
            &format!("delete {kind}"),
        );
    }
    let verb_label = format!("delete {kind_list}");
    if targets.named_count == 0 && !has_selector {
        return ctx.deny("kubectl delete needs the name of the object to delete (or a selector, which needs approval)".to_string(), &verb_label);
    }
    if !has_selector
        && !has_force
        && targets.is_one_named_object()
        && targets.every_builtin_kind_in(SAFE_DELETE_KINDS)
    {
        return ctx.allowed(
            KubectlCommandTier::SafeWrite,
            "deleting one named pod is a bounded change: its controller recreates it".to_string(),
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
    ctx.allowed(KubectlCommandTier::RiskyWrite, reason, &verb_label)
}

fn evaluate_write_verb(input: &WriteEvalInput<'_>) -> Option<KubectlPolicyResult> {
    let WriteEvalInput {
        ctx,
        parsed,
        verb,
        subcommand,
        targets,
        kind_list,
        written_kind_list,
        has_all,
        has_selector,
        ..
    } = *input;
    if verb == "rollout" {
        let rollout_verb = format!("rollout {subcommand}");
        if !matches!(subcommand, "restart" | "undo" | "pause" | "resume") {
            let shown = if subcommand.is_empty() {
                "(missing subcommand)"
            } else {
                subcommand
            };
            return Some(ctx.deny(
                format!("kubectl rollout {shown} is not allowed"),
                &rollout_verb,
            ));
        }
        let (tier, reason) = if has_selector || has_all {
            (KubectlCommandTier::RiskyWrite, format!("kubectl {rollout_verb} with a selector or --all touches many workloads at once"))
        } else if targets.named_count == 0 {
            let every = if kind_list.is_empty() {
                "workload"
            } else {
                kind_list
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
        return Some(ctx.allowed(tier, reason, &rollout_verb));
    }

    if verb == "delete" {
        return Some(evaluate_delete_verb(input));
    }

    if verb == "scale" {
        if has_all || has_selector {
            return Some(ctx.allowed(
                KubectlCommandTier::RiskyWrite,
                "kubectl scale with a selector or --all touches many objects at once".to_string(),
                verb,
            ));
        }
        let replicas = parsed.values("replicas");
        if replicas.is_empty() {
            return Some(ctx.deny("kubectl scale needs --replicas".to_string(), verb));
        }
        if !targets.is_one_named_object() {
            return Some(ctx.allowed(
                KubectlCommandTier::RiskyWrite,
                "kubectl scale names several workloads (or none) at once".to_string(),
                verb,
            ));
        }
        if !targets.every_builtin_kind_in(SCALE_SAFE_KINDS) {
            return Some(ctx.allowed(KubectlCommandTier::RiskyWrite, format!("kubectl scale of {written_kind_list} is not a safe change (only a Deployment, StatefulSet or ReplicaSet is)"), verb));
        }
        for value in replicas {
            let count = js_trim(value);
            if count.is_empty() || !count.bytes().all(|b| b.is_ascii_digit()) {
                return Some(ctx.allowed(
                    KubectlCommandTier::RiskyWrite,
                    format!(
                        "--replicas={value} is not a replica count kubectl scale can apply safely"
                    ),
                    verb,
                ));
            }
            if count.bytes().all(|b| b == b'0') {
                return Some(ctx.allowed(KubectlCommandTier::RiskyWrite, "scaling to zero replicas stops the workload: an outage, not a reversible nudge".to_string(), verb));
            }
        }
        return Some(
            ctx.allowed(
                KubectlCommandTier::SafeWrite,
                "kubectl scale of one named workload to a non-zero count is a reversible change"
                    .to_string(),
                verb,
            ),
        );
    }

    if matches!(verb, "cordon" | "uncordon") {
        if has_all || has_selector {
            return Some(ctx.allowed(
                KubectlCommandTier::RiskyWrite,
                format!("kubectl {verb} with a selector or --all touches many nodes at once"),
                verb,
            ));
        }
        let nodes = parsed.positionals.get(1..).unwrap_or_default();
        if nodes.len() != 1 || !names_only_nodes(nodes) {
            return Some(ctx.allowed(KubectlCommandTier::RiskyWrite, format!("kubectl {verb} of anything but one named node touches several nodes (or none) at once"), verb));
        }
        return Some(ctx.allowed(
            KubectlCommandTier::SafeWrite,
            format!("kubectl {verb} of one node is a reversible change"),
            verb,
        ));
    }

    if matches!(verb, "label" | "annotate") {
        let keys = label_keys(verb, &parsed.positionals);
        if has_all || has_selector {
            return Some(ctx.allowed(
                KubectlCommandTier::RiskyWrite,
                format!("kubectl {verb} with a selector or --all touches many objects at once"),
                verb,
            ));
        }
        if !targets.is_one_named_object() {
            return Some(ctx.allowed(
                KubectlCommandTier::RiskyWrite,
                format!("kubectl {verb} names several objects (or none) at once"),
                verb,
            ));
        }
        let (plural, singular) = if verb == "label" {
            ("labels", "label")
        } else {
            ("annotations", "annotation")
        };
        if !targets.every_builtin_kind_in(LABEL_SAFE_KINDS) {
            return Some(ctx.allowed(KubectlCommandTier::RiskyWrite, format!("{plural} on {written_kind_list} can steer admission, scheduling, identity or traffic (only a pod or workload is a safe target)"), verb));
        }
        if let Some(key) = keys.iter().find(|key| is_reserved_key(key)) {
            return Some(ctx.allowed(KubectlCommandTier::RiskyWrite, format!("{key} is a key Kubernetes or a cluster controller acts on, not a plain {singular}"), verb));
        }
        return Some(ctx.allowed(
            KubectlCommandTier::SafeWrite,
            format!("kubectl {verb} of one named pod or workload is a reversible change"),
            verb,
        ));
    }

    None
}

fn check_read_only_verbs(
    ctx: &EvalCtx<'_>,
    verb: &str,
    subcommand: &str,
) -> Option<KubectlPolicyResult> {
    if READ_VERBS.contains(&verb) {
        return Some(ctx.allowed(
            KubectlCommandTier::Read,
            format!("kubectl {verb} only reads the cluster"),
            verb,
        ));
    }
    if verb == "cluster-info" {
        if subcommand == "dump" {
            return Some(ctx.deny(
                "kubectl cluster-info dump exports the whole cluster; inspect specific resources instead".to_string(),
                "cluster-info dump",
            ));
        }
        return Some(ctx.allowed(
            KubectlCommandTier::Read,
            "kubectl cluster-info only reads the cluster".to_string(),
            verb,
        ));
    }
    if verb == "auth" {
        if matches!(subcommand, "can-i" | "whoami") {
            return Some(ctx.allowed(
                KubectlCommandTier::Read,
                format!("kubectl auth {subcommand} only reads the cluster"),
                &format!("auth {subcommand}"),
            ));
        }
        let shown = if subcommand.is_empty() {
            "(missing subcommand)"
        } else {
            subcommand
        };
        return Some(ctx.deny(
            format!("kubectl auth {shown} is not allowed"),
            &format!("auth {subcommand}"),
        ));
    }
    if verb == "rollout" && matches!(subcommand, "status" | "history") {
        return Some(ctx.allowed(
            KubectlCommandTier::Read,
            format!("kubectl rollout {subcommand} only reads the cluster"),
            &format!("rollout {subcommand}"),
        ));
    }
    None
}

fn check_restricted_write_targets(
    ctx: &EvalCtx<'_>,
    parsed: &ParsedArgs,
    verb: &str,
    targets: &NamedKinds,
    has_all: bool,
    has_selector: bool,
) -> Option<KubectlPolicyResult> {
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
                return Some(ctx.deny(
                    format!("kubectl {verb} on the resource category \"{kind}\" is never allowed for OneUptime AI: kubectl expands a category into every kind in it (api-extensions alone covers CRDs, APIServices and admission webhooks), so name the kind instead"),
                    &format!("{verb} {kind}"),
                ));
            }
            // A delete of these is judged below, by NEVER_DELETE_KINDS.
            if verb == "delete" {
                continue;
            }
            if RBAC_KINDS.contains(&kind.as_str()) {
                if let Some(key) = &cluster_role_aggregation_key {
                    return Some(ctx.deny(
                        format!("kubectl {verb} of {key} on a ClusterRole is never allowed for OneUptime AI: it merges the role's rules into admin/edit/view and so grants them to everyone bound to those, a privilege grant, not a fix"),
                        &format!("{verb} clusterrole"),
                    ));
                }
                return Some(ctx.deny(
                    format!("kubectl {verb} on {kind} objects is never allowed for OneUptime AI: roles and role bindings decide who may do what in the cluster, and changing them is a privilege grant, not a fix (a human makes RBAC changes)"),
                    &format!("{verb} {kind}"),
                ));
            }
            if ADMISSION_AND_API_EXTENSION_KINDS.contains(&kind.as_str()) {
                return Some(ctx.deny(
                    format!("kubectl {verb} on {kind} objects is never allowed for OneUptime AI: admission webhooks and policies, APIServices and CRDs decide what the API server admits and serves for the whole cluster, and changing one can switch a cluster control off as surely as deleting it (a human makes that change)"),
                    &format!("{verb} {kind}"),
                ));
            }
        }
    }

    if matches!(verb, "label" | "annotate") && targets.has("namespace") {
        if let Some(key) = label_keys(verb, &parsed.positionals)
            .into_iter()
            .find(|key| is_pod_security_key(key))
        {
            return Some(ctx.deny(
                format!("kubectl {verb} of {key} on a namespace is never allowed for OneUptime AI: pod-security.kubernetes.io keys are Pod Security Admission's controls, which decide whether privileged pods may run there"),
                &format!("{verb} namespace"),
            ));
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
        return Some(ctx.deny(
            format!("kubectl {verb} of Namespace objects {how} is never allowed for OneUptime AI: it can change kube-system's Namespace object (or another protected one) without naming it, so name each Namespace object (namespace/NAME)"),
            &format!("{verb} namespace"),
        ));
    }
    None
}

/// `KubectlPolicy.evaluateArgs`: how far OneUptime AI may run `args` (the
/// argv after "kubectl"), and why.
pub fn evaluate_args(args: &[String]) -> KubectlPolicyResult {
    let display_command = render_display_command(args);
    let early_deny = |reason: String, verb: &str| KubectlPolicyResult {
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
        return early_deny(NO_VERB_MESSAGE.to_string(), "");
    }
    if args.len() > MAX_TOKENS {
        return early_deny(
            format!("A kubectl command may have at most {MAX_TOKENS} arguments."),
            "",
        );
    }
    if args.iter().any(|arg| arg.contains(['\n', '\r', '\0'])) {
        return early_deny("Arguments may not contain line breaks.".to_string(), "");
    }

    let parsed = parse_args(args);
    let raw_verb = parsed.positional(0);
    let verb = raw_verb.to_lowercase();
    let verb = verb.as_str();

    if DENIED_VERBS.contains(&verb) {
        return early_deny(
            format!("kubectl {verb} is not allowed for OneUptime AI"),
            verb,
        );
    }
    if let Some(violation) = &parsed.violation {
        return early_deny(violation.clone(), "");
    }
    if verb.is_empty() {
        return early_deny(NO_VERB_MESSAGE.to_string(), "");
    }
    // kubectl matches commands case-sensitively: "Delete" is not delete
    // but a kubectl-Delete plugin.
    if raw_verb != verb {
        return early_deny(format!("kubectl matches commands case-sensitively, so \"{raw_verb}\" is not kubectl {verb}: kubectl would look for a kubectl-{raw_verb} plugin on the Runner (write the verb in lowercase)"), verb);
    }

    let raw_subcommand = parsed.positional(1);
    let subcommand = raw_subcommand.to_lowercase();
    let subcommand = subcommand.as_str();
    if SUBCOMMAND_VERBS.contains(&verb) && raw_subcommand != subcommand {
        return early_deny(format!("kubectl matches commands case-sensitively, so \"{raw_subcommand}\" is not the kubectl {verb} {subcommand} command (write the subcommand in lowercase)"), &format!("{verb} {subcommand}"));
    }
    if let Some(problem) = find_streaming_flag(&parsed) {
        return early_deny(problem, "");
    }
    if let Some(problem) = find_output_format_problem(&parsed) {
        return early_deny(problem, "");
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
        return early_deny(format!("the namespace is set more than once ({}); kubectl silently uses the last one, so set -n once", listed.join(", ")), verb);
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

    let ctx = EvalCtx {
        args,
        display_command,
        namespace,
        protected_namespace,
        always_human_reason,
    };

    let kind_list = targets.kinds.join(",");
    let written_kind_list = targets.raw_kinds.join(",");

    if OBJECT_VERBS.contains(&verb) {
        if let Some(kind) = targets
            .kinds
            .iter()
            .find(|kind| CREDENTIAL_KINDS.contains(&kind.as_str()))
        {
            return ctx.deny(format!("kubectl {verb} on Secret objects is never allowed for OneUptime AI: it never reads, changes or deletes Secrets, whose values would otherwise reach the model and the job record (describe the workload that uses the Secret instead)"), &format!("{verb} {kind}"));
        }
    }

    if verb == "create" {
        if let Some(res) = check_create_verb(&ctx, &parsed, raw_subcommand, subcommand, create_kind)
        {
            return res;
        }
    }

    if verb == "set" {
        if let Some(res) = check_set_verb(&ctx, &parsed, raw_subcommand, subcommand) {
            return res;
        }
    }

    if let Some(res) = check_read_only_verbs(&ctx, verb, subcommand) {
        return res;
    }

    // --overrides replaces the object kubectl generates with whatever its
    // JSON describes.
    if let Some(flag) = OBJECT_OVERRIDE_FLAGS.iter().find(|flag| parsed.has(flag)) {
        let label = if SUBCOMMAND_VERBS.contains(&verb) {
            format!("{verb} {subcommand}")
        } else {
            verb.to_string()
        };
        return ctx.deny(format!("kubectl {label} with --{flag} is never allowed for OneUptime AI: --overrides (merged as --override-type says) replaces the object kubectl expose generates with whatever its JSON describes, of any kind and in any namespace (a ClusterRoleBinding, a PriorityClass, a Job running any image), so the command no longer says what it creates (write the Service kubectl expose makes with its own flags: --port, --target-port, --name, --type, --protocol)"), &label);
    }
    if has_all_namespaces {
        let label = if verb == "rollout" {
            format!("rollout {subcommand}")
        } else {
            verb.to_string()
        };
        return ctx.deny(
            format!("kubectl {label} across all namespaces is not allowed"),
            &label,
        );
    }

    if let Some(res) =
        check_restricted_write_targets(&ctx, &parsed, verb, &targets, has_all, has_selector)
    {
        return res;
    }

    let write_input = WriteEvalInput {
        ctx: &ctx,
        parsed: &parsed,
        verb,
        subcommand,
        targets: &targets,
        kind_list: &kind_list,
        written_kind_list: &written_kind_list,
        has_all,
        has_selector,
        has_force,
    };
    if let Some(res) = evaluate_write_verb(&write_input) {
        return res;
    }

    if verb == "patch" {
        let patch_types = read_patch_types(parsed.values("type"));
        for body in parsed.values("p").iter().chain(parsed.values("patch")) {
            if let Some(problem) =
                find_patch_body_problem(body, &patch_types, targets.has("namespace"))
            {
                return ctx.deny(problem, "patch");
            }
        }
    }

    if RISKY_WRITE_VERBS.contains(&verb) {
        let verb_label = if matches!(verb, "set" | "create") {
            format!("{verb} {subcommand}")
        } else {
            verb.to_string()
        };
        return ctx.allowed(KubectlCommandTier::RiskyWrite, format!("kubectl {verb_label} can change what is deployed or affect many pods, so a human must approve it"), &verb_label);
    }

    ctx.deny(format!("kubectl {verb} is not a command OneUptime AI may run (for a word it does not know, kubectl would look for a kubectl-{verb} plugin on the Runner and run it)"), verb)
}

/// `CLUSTER_SCOPED_KINDS`: the kinds of `CLUSTER_SCOPED_KIND_GROUPS`.
pub(super) fn cluster_scoped_kinds() -> Vec<&'static str> {
    CLUSTER_SCOPED_KIND_GROUPS
        .iter()
        .map(|(kind, _)| *kind)
        .collect()
}
