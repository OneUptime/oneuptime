//! The Runner's kubectl guard and write scope against Node's
//! (`packages/Runner/Utils/KubectlArgvGuard.ts`,
//! `packages/Common/Utils/AiRemediation/KubectlWriteScope.ts`).

use ou_runbook::{
    evaluate_kubectl_argv, GovernanceError, KubectlArgvGuard, KubectlCommandTier, KubectlPosture,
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
    }
}

fn refusal(result: Result<KubectlCommandTier, GovernanceError>) -> String {
    match result {
        Err(GovernanceError::KubectlRefused(reason)) => reason,
        other => format!("not refused: {other:?}"),
    }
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
    ));
    assert!(reason.contains("oneuptime-agent"), "{reason}");
    // Naming another namespace is fine.
    assert_eq!(
        evaluate_kubectl_argv(
            &argv(&["scale", "deployment/web", "--replicas=2", "-n", "shop"]),
            RunnerJobOrigin::AiRemediation,
            &posture,
        ),
        Ok(KubectlCommandTier::Write)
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
    ));
    assert!(reason.contains("oneuptime-agent"), "{reason}");
    Ok(())
}

#[test]
fn a_write_whose_namespace_cannot_be_told_is_refused() -> TestResult {
    // No -n and no known pod namespace: nothing says where it would land.
    let reason = refusal(evaluate_kubectl_argv(
        &argv(&["scale", "deployment/web", "--replicas=2"]),
        RunnerJobOrigin::AiRemediation,
        &in_cluster(None, &[]),
    ));
    assert!(reason.contains("names no namespace"), "{reason}");
    // `-n` as the last token names none either.
    let reason = refusal(evaluate_kubectl_argv(
        &argv(&["scale", "deployment/web", "--replicas=2", "-n"]),
        RunnerJobOrigin::AiRemediation,
        &in_cluster(Some("oneuptime-agent"), &[]),
    ));
    assert!(reason.contains("names no namespace"), "{reason}");
    // Nor does a blank one.
    let reason = refusal(evaluate_kubectl_argv(
        &argv(&["scale", "deployment/web", "--replicas=2", "--namespace="]),
        RunnerJobOrigin::AiRemediation,
        &in_cluster(Some("oneuptime-agent"), &[]),
    ));
    assert!(reason.contains("names no namespace"), "{reason}");
    Ok(())
}

#[test]
fn write_namespaces_bound_where_a_write_may_land() -> TestResult {
    let posture = in_cluster(Some("oneuptime-agent"), &["shop", "payments"]);
    assert_eq!(
        evaluate_kubectl_argv(
            &argv(&["rollout", "restart", "deployment/web", "-n", "Payments"]),
            RunnerJobOrigin::AiRemediation,
            &posture,
        ),
        Ok(KubectlCommandTier::Write)
    );
    let reason = refusal(evaluate_kubectl_argv(
        &argv(&["rollout", "restart", "deployment/web", "-n", "default"]),
        RunnerJobOrigin::AiRemediation,
        &posture,
    ));
    assert!(reason.contains("default"), "{reason}");
    Ok(())
}
