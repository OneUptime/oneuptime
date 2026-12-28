//! The Runner's kubectl guard and write scope against Node's
//! (`packages/Runner/Utils/KubectlArgvGuard.ts`,
//! `packages/Common/Utils/AiRemediation/KubectlWriteScope.ts`).

use ou_runbook::{
    evaluate_kubectl_argv, GovernanceError, KubectlArgvGuard, KubectlPolicyResult, KubectlPosture,
    RunnerJobOrigin,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn argv(tokens: &[&str]) -> Vec<String> {
    tokens.iter().map(|t| (*t).to_string()).collect()
}

fn in_cluster(pod_namespace: Option<&str>, write_namespaces: &[&str]) -> KubectlPosture {
    KubectlPosture {
        allow_writes: true,
        allow_node_operations: false,
        write_namespaces: write_namespaces.iter().map(|n| (*n).to_string()).collect(),
        runner_pod_namespace: pod_namespace.map(str::to_string),
        ..KubectlPosture::default()
    }
}

fn refusal(result: Result<KubectlPolicyResult, GovernanceError>) -> String {
    match result {
        Err(GovernanceError::KubectlRefused(reason)) => reason,
        other => format!("not refused: {other:?}"),
    }
}

/// Node's executor words for a write-scope refusal.
fn scoped(reason: String) -> String {
    format!("Refused by the Runner: {reason}")
}

/// Node's executor words for a command its kubectl policy denies.
fn policy(reason: &str) -> String {
    format!("Refused by the Runner's kubectl policy: {reason}.")
}

/// Whether the Runner lets the command run (its refusal otherwise).
fn runs(result: Result<KubectlPolicyResult, GovernanceError>) -> Result<(), String> {
    result.map(|_| ()).map_err(|refusal| refusal.to_string())
}

#[test]
fn a_short_output_flag_with_an_empty_value_reads_the_next_token() -> TestResult {
    // `-o=` has no value of its own, so Node reads the next token as it.
    let reason = KubectlArgvGuard::get_refusal_reason(&argv(&[
        "get",
        "pods",
        "-o=",
        "jsonpath-file=/etc/passwd",
    ]))
    .ok_or("-o= followed by a file-backed format was allowed")?;
    assert!(reason.contains("jsonpath-file"), "{reason}");
    // The inline form is still fine.
    assert_eq!(
        KubectlArgvGuard::get_refusal_reason(&argv(&["get", "pods", "-o=", "wide"])),
        None
    );
    Ok(())
}

#[test]
fn a_write_without_a_namespace_lands_in_the_pods_own() -> TestResult {
    // In-cluster, kubectl writes where the Runner's pod runs when no -n is
    // given, and the Runner never writes into its own namespace.
    let posture = in_cluster(Some("oneuptime-agent"), &[]);
    let reason = refusal(evaluate_kubectl_argv(
        &argv(&["scale", "deployment/web", "--replicas=2"]),
        RunnerJobOrigin::AiRemediation,
        &posture,
        false,
    ));
    assert!(reason.contains("oneuptime-agent"), "{reason}");
    // Naming another namespace is fine.
    assert_eq!(
        runs(evaluate_kubectl_argv(
            &argv(&["scale", "deployment/web", "--replicas=2", "-n", "shop"]),
            RunnerJobOrigin::AiRemediation,
            &posture,
            false,
        )),
        Ok(())
    );
    // Namespaces compare as Node normalizes them: trimmed, lower-case.
    let reason = refusal(evaluate_kubectl_argv(
        &argv(&[
            "scale",
            "deployment/web",
            "--replicas=2",
            "-n",
            " OneUptime-Agent ",
        ]),
        RunnerJobOrigin::AiRemediation,
        &posture,
        false,
    ));
    assert!(reason.contains("oneuptime-agent"), "{reason}");
    Ok(())
}

#[test]
fn a_write_whose_namespace_cannot_be_told_is_refused() -> TestResult {
    // With no scope at all (no namespace list, no pod namespace), Node
    // leaves where a write lands to the credential's RBAC.
    assert_eq!(
        runs(evaluate_kubectl_argv(
            &argv(&["scale", "deployment/web", "--replicas=2"]),
            RunnerJobOrigin::AiRemediation,
            &in_cluster(None, &[]),
            false,
        )),
        Ok(())
    );
    // `-n` as the last token: no namespace can be read.
    let reason = refusal(evaluate_kubectl_argv(
        &argv(&["scale", "deployment/web", "--replicas=2", "-n"]),
        RunnerJobOrigin::AiRemediation,
        &in_cluster(Some("oneuptime-agent"), &[]),
        false,
    ));
    assert!(
        reason.contains("cannot tell for certain which namespace")
            && reason.contains("(\"-n\" has no namespace after it)"),
        "{reason}"
    );
    // Nor does a blank one.
    let reason = refusal(evaluate_kubectl_argv(
        &argv(&["scale", "deployment/web", "--replicas=2", "--namespace="]),
        RunnerJobOrigin::AiRemediation,
        &in_cluster(Some("oneuptime-agent"), &[]),
        false,
    ));
    assert!(reason.contains("names no namespace"), "{reason}");
    Ok(())
}

#[test]
fn write_namespaces_bound_where_a_write_may_land() -> TestResult {
    let posture = in_cluster(Some("oneuptime-agent"), &["shop", "payments"]);
    assert_eq!(
        runs(evaluate_kubectl_argv(
            &argv(&["rollout", "restart", "deployment/web", "-n", "Payments"]),
            RunnerJobOrigin::AiRemediation,
            &posture,
            false,
        )),
        Ok(())
    );
    let reason = refusal(evaluate_kubectl_argv(
        &argv(&["rollout", "restart", "deployment/web", "-n", "default"]),
        RunnerJobOrigin::AiRemediation,
        &posture,
        false,
    ));
    assert!(reason.contains("default"), "{reason}");
    Ok(())
}

const NOT_ALLOWED: &str = "flag is not allowed on this Runner (OneUptime AI may only use the cluster access this Runner was given, and kubectl may never read or write files on the Runner's host, use another identity, or issue raw API requests)";

#[test]
fn the_guard_explains_a_refusal_in_nodes_words() -> TestResult {
    let reason = |tokens: &[&str]| KubectlArgvGuard::get_refusal_reason(&argv(tokens));
    assert_eq!(
        reason(&["get", "pods", "--kubeconfig=/root/.kube/config"]),
        Some(format!("the --kubeconfig {NOT_ALLOWED}"))
    );
    assert_eq!(
        reason(&["apply", "-f", "pod.yaml"]),
        Some(format!("the -f {NOT_ALLOWED}"))
    );
    assert_eq!(
        reason(&["get", "pods", "--as-group=system:masters"]),
        Some(format!("the --as-group {NOT_ALLOWED}"))
    );
    assert_eq!(
        reason(&["run", "x", "--image=busybox", "--overrides={}"]),
        Some("the --overrides flag is not allowed on this Runner (it replaces the object kubectl creates with whatever its value describes — any kind, in any namespace — so what the command changes cannot be known before it runs)".to_string())
    );
    let file_backed = |value: &str| {
        Some(format!("the output format \"{value}\" reads a template file from the Runner's host and echoes its contents; only inline output formats (json, yaml, wide, name, jsonpath=..., custom-columns=..., go-template=...) are allowed"))
    };
    assert_eq!(
        reason(&["get", "pods", "-ojsonpath-file=/etc/passwd"]),
        file_backed("jsonpath-file=/etc/passwd")
    );
    assert_eq!(
        reason(&["get", "pods", "--output", "go-template-file=/x"]),
        file_backed("go-template-file=/x")
    );
    // Inline output formats pass, in either spelling.
    assert_eq!(reason(&["get", "pods", "--output=json"]), None);
    assert_eq!(reason(&["get", "pods", "-o", "wide"]), None);
    Ok(())
}

#[test]
fn recursive_is_a_boolean_only_on_explain() -> TestResult {
    let reason = |tokens: &[&str]| KubectlArgvGuard::get_refusal_reason(&argv(tokens));
    assert_eq!(reason(&["explain", "pods", "--recursive"]), None);
    assert_eq!(reason(&["explain", "pods", "--recursive=false"]), None);
    assert_eq!(
        reason(&["explain", "pods", "--recursive=dir"]),
        Some(format!("the --recursive {NOT_ALLOWED}"))
    );
    assert_eq!(
        reason(&["get", "pods", "--recursive"]),
        Some(format!("the --recursive {NOT_ALLOWED}"))
    );
    // Only a certain verb earns the exception: a flag before it makes it uncertain.
    assert_eq!(
        reason(&["-v=1", "explain", "pods", "--recursive"]),
        Some(format!("the -v {NOT_ALLOWED}"))
    );
    Ok(())
}

#[test]
fn the_verb_is_certain_only_after_global_flags() -> TestResult {
    let verb = |tokens: &[&str]| KubectlArgvGuard::get_certain_verb(&argv(tokens));
    assert_eq!(
        verb(&["--namespace", "web", "get", "pods"]).as_deref(),
        Some("get")
    );
    assert_eq!(verb(&["--Namespace=web", "get"]).as_deref(), Some("get"));
    assert_eq!(
        verb(&["--request_timeout", "5s", "logs"]).as_deref(),
        Some("logs")
    );
    assert_eq!(
        verb(&["--match-server-version", "top"]).as_deref(),
        Some("top")
    );
    assert_eq!(verb(&["-nweb", "get"]).as_deref(), Some("get"));
    assert_eq!(
        verb(&["-n", "web", "describe"]).as_deref(),
        Some("describe")
    );
    assert_eq!(verb(&["-", "pods"]).as_deref(), Some("-"));
    // Nothing but flags, a `--`, or any other flag first: no certain verb.
    assert_eq!(verb(&["-n", "web"]), None);
    assert_eq!(verb(&["--", "get"]), None);
    assert_eq!(verb(&["--all-namespaces", "get"]), None);
    assert_eq!(verb(&["-A", "get"]), None);
    Ok(())
}

#[test]
fn a_namespace_set_twice_is_refused() -> TestResult {
    // kubectl keeps the last -n, so a reader seeing the first would be wrong
    // about where the command runs (Node's KubectlPolicy refuses it).
    let posture = in_cluster(Some("oneuptime-agent"), &[]);
    let reason = refusal(evaluate_kubectl_argv(
        &argv(&[
            "scale",
            "deployment/web",
            "--replicas=0",
            "-n",
            "shop",
            "-n",
            "oneuptime-agent",
        ]),
        RunnerJobOrigin::AiRemediation,
        &posture,
        false,
    ));
    assert_eq!(
        reason,
        policy("the namespace is set more than once (\"shop\", \"oneuptime-agent\"); kubectl silently uses the last one, so set -n once")
    );
    let reason = refusal(evaluate_kubectl_argv(
        &argv(&["get", "pods", "-nshop", "--namespace=kube-system"]),
        RunnerJobOrigin::AiInvestigation,
        &posture,
        false,
    ));
    assert!(
        reason.starts_with(
            "Refused by the Runner's kubectl policy: the namespace is set more than once"
        ),
        "{reason}"
    );
    // After `--` nothing is a flag to kubectl.
    assert_eq!(
        runs(evaluate_kubectl_argv(
            &argv(&["get", "pods", "-n", "shop", "--", "-n", "x"]),
            RunnerJobOrigin::AiInvestigation,
            &posture,
            false,
        )),
        Ok(())
    );
    Ok(())
}

/// The holes a plain `-n` reading leaves: every namespace (`-A`), a
/// namespace inside a short-flag cluster (`-wn`), Namespace objects (judged
/// by name, whatever `-n` says) and cluster-scoped objects. Node's executor
/// asks its kubectl policy first, which refuses several of them before the
/// write scope does; each message is the one Node's `KubectlExecutor.execute`
/// gives for the same argv on the same Runner.
#[test]
fn a_write_is_held_to_the_namespaces_it_really_changes() -> TestResult {
    let posture = in_cluster(Some("oneuptime"), &["allowed"]);
    let evaluate = |tokens: &[&str]| {
        evaluate_kubectl_argv(
            &argv(tokens),
            RunnerJobOrigin::AiRemediation,
            &posture,
            true,
        )
    };
    let scope = r#"This Runner only lets OneUptime AI change "allowed" (ONEUPTIME_KUBECTL_WRITE_NAMESPACES, from aiAccess.remediation.namespaces on the Kubernetes agent chart). It never changes its own namespace "oneuptime" (ONEUPTIME_RUNNER_POD_NAMESPACE). Reads are not restricted."#;
    let refused = [
        (
            vec!["delete", "pods", "--all", "-n", "allowed", "-A"],
            policy("kubectl delete across all namespaces is not allowed"),
        ),
        (
            vec!["label", "pods", "--all", "a=b", "-n", "allowed", "-A"],
            policy("kubectl label across all namespaces is not allowed"),
        ),
        (
            vec![
                "annotate",
                "pods",
                "p",
                "a=b",
                "--all-namespaces=false",
                "-n",
                "allowed",
            ],
            policy("kubectl annotate across all namespaces is not allowed"),
        ),
        (
            vec![
                "scale",
                "deployment/web",
                "--replicas=2",
                "-wn",
                "kube-system",
            ],
            policy("the -w flag streams until kubectl is killed; OneUptime AI reads a bounded snapshot (-w=false is fine)"),
        ),
        (
            vec!["label", "namespace", "kube-system", "a=b", "-n", "allowed"],
            scoped(format!(
                r#""kubectl label namespace kube-system a=b -n allowed" would change the Namespace object "kube-system", which is outside the namespaces this Runner lets OneUptime AI change (a Namespace object is judged by its name; -n does not apply to it). {scope}"#
            )),
        ),
        (
            vec!["delete", "clusterrole/foo", "-n", "allowed"],
            policy("deleting clusterrole objects is never allowed for OneUptime AI"),
        ),
        (
            vec![
                "delete",
                "ClusterRoleBinding.rbac.authorization.k8s.io",
                "x",
                "-n",
                "allowed",
            ],
            policy("deleting clusterrolebinding objects is never allowed for OneUptime AI"),
        ),
        (
            vec!["delete", "pod", "p", "-n", "-A"],
            scoped(format!(
                r#""kubectl delete pod p -n -A" would change namespace "-a", which is outside the namespaces this Runner lets OneUptime AI change. {scope}"#
            )),
        ),
        (
            vec![
                "create",
                "clusterrolebinding",
                "x",
                "--clusterrole=cluster-admin",
                "-n",
                "allowed",
            ],
            policy("kubectl create clusterrolebinding is never allowed for OneUptime AI: roles, role bindings and ServiceAccounts decide who may do what in the cluster, and creating one is a privilege grant, not a fix (a human makes RBAC changes)"),
        ),
        (
            vec!["label", "namespaces", "-l", "team=x", "a=b"],
            policy("kubectl label of Namespace objects by a selector or --all is never allowed for OneUptime AI: it can change kube-system's Namespace object (or another protected one) without naming it, so name each Namespace object (namespace/NAME)"),
        ),
    ];
    for (tokens, reason) in refused {
        assert_eq!(refusal(evaluate(&tokens)), reason, "{tokens:?}");
    }
    // What stays inside the scope still runs.
    for tokens in [
        vec!["label", "namespace", "allowed", "a=b", "-n", "allowed"],
        vec!["scale", "deployment/web", "--replicas=2", "-n", "allowed"],
    ] {
        assert_eq!(runs(evaluate(&tokens)), Ok(()), "{tokens:?}");
    }
    Ok(())
}

/// An argv, the Runner's pod namespace and write namespaces, whether it
/// runs with a credential's kubeconfig, and why Node refuses it.
type ScopedWrite = (
    Vec<&'static str>,
    Option<&'static str>,
    &'static [&'static str],
    bool,
    String,
);

#[test]
fn a_write_scope_judges_namespace_objects_and_namespaces_as_nodes_does() -> TestResult {
    let allowed = r#"This Runner only lets OneUptime AI change "allowed" (ONEUPTIME_KUBECTL_WRITE_NAMESPACES, from aiAccess.remediation.namespaces on the Kubernetes agent chart)."#;
    let own = r#"It never changes its own namespace "oneuptime" (ONEUPTIME_RUNNER_POD_NAMESPACE)."#;
    let reads = "Reads are not restricted.";
    // Each refusal as Node's KubectlExecutor.execute words it for the same
    // argv, scope and kubeconfig.
    let cases: Vec<ScopedWrite> = vec![
        (
            vec!["label", "namespaces", "-l", "team=x", "a=b"],
            None,
            &["allowed"],
            false,
            policy("kubectl label of Namespace objects by a selector or --all is never allowed for OneUptime AI: it can change kube-system's Namespace object (or another protected one) without naming it, so name each Namespace object (namespace/NAME)"),
        ),
        (
            vec!["label", "namespace", "oneuptime", "a=b"],
            Some("oneuptime"),
            &["allowed"],
            false,
            scoped(format!(
                r#""kubectl label namespace oneuptime a=b" would change the Namespace object "oneuptime" — the namespace this Runner itself runs in; a change there could reconfigure the Kubernetes agent or this Runner, so OneUptime AI never makes one. {allowed} {own} {reads}"#
            )),
        ),
        (
            vec!["label", "namespace", "oneuptime", "a=b"],
            Some("oneuptime"),
            &[],
            false,
            scoped(format!(
                r#""kubectl label namespace oneuptime a=b" would change the Namespace object "oneuptime" — the namespace this Runner itself runs in; a change there could reconfigure the Kubernetes agent or this Runner, so OneUptime AI never makes one. {own} {reads}"#
            )),
        ),
        (
            vec!["delete", "clusterrole/a", "clusterrole/b", "-n", "allowed"],
            Some("oneuptime"),
            &["allowed"],
            false,
            policy("deleting clusterrole objects is never allowed for OneUptime AI"),
        ),
        (
            vec!["delete", "--all", "-n", "kube-system"],
            Some("oneuptime"),
            &["allowed"],
            false,
            policy("kubectl delete --all is not allowed"),
        ),
        (
            vec!["delete", "--all", "-n", "allowed"],
            Some("oneuptime"),
            &["allowed"],
            false,
            policy("kubectl delete --all is not allowed"),
        ),
        (
            vec!["delete", "pod", "web", "-n", "kube-system", "--"],
            Some("oneuptime"),
            &["allowed"],
            false,
            scoped(format!(
                r#""kubectl delete pod web -n kube-system --" would change namespace "kube-system", which is outside the namespaces this Runner lets OneUptime AI change. {allowed} {own} {reads}"#
            )),
        ),
        (
            vec!["delete", "pod", "web", "--", "-n", "kube-system"],
            Some("oneuptime"),
            &["allowed"],
            false,
            scoped(format!(
                r#"this Runner cannot tell for certain which namespace "kubectl delete pod web -- -n kube-system" changes ("-n" comes after "--", where kubectl does not read it as a flag). {allowed} {own} {reads} Put the namespace first so it cannot be misread: kubectl -n <namespace> ..."#
            )),
        ),
        (
            vec!["scale", "deployment/web", "--replicas=2", "-n", "oneuptime"],
            Some("oneuptime"),
            &["allowed"],
            false,
            scoped(format!(
                r#""kubectl scale deployment/web --replicas=2 -n oneuptime" would change namespace "oneuptime", the namespace this Runner itself runs in — a change there could scale away or reconfigure the Kubernetes agent or this Runner, so OneUptime AI never makes one. {allowed} {own} {reads}"#
            )),
        ),
        (
            vec!["scale", "deployment/web", "--replicas=2"],
            None,
            &["allowed"],
            true,
            scoped(format!(
                r#""kubectl scale deployment/web --replicas=2" names no namespace, so kubectl would run it in "default", which is outside the namespaces this Runner lets OneUptime AI change. {allowed} {reads} Name the target namespace with -n <namespace>."#
            )),
        ),
        (
            vec!["scale", "deployment/web", "--replicas=2"],
            None,
            &["allowed"],
            false,
            scoped(format!(
                r#""kubectl scale deployment/web --replicas=2" names no namespace and this Runner cannot tell which one it would change. {allowed} {reads} Name the namespace with -n <namespace>."#
            )),
        ),
    ];
    for (tokens, pod_namespace, write_namespaces, uses_credential, reason) in cases {
        let evaluated = evaluate_kubectl_argv(
            &argv(&tokens),
            RunnerJobOrigin::AiRemediation,
            &in_cluster(pod_namespace, write_namespaces),
            uses_credential,
        );
        assert_eq!(refusal(evaluated), reason, "{tokens:?}");
    }
    Ok(())
}
