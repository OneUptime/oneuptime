//! Kubectl command guard, policy, and write-scope enforcement for `ou-agent`.
//!
//! Delegates directly to `ou-kubectl-policy`'s [`KubectlArgvGuard`], [`kubectl_policy`](ou_kubectl_policy::kubectl_policy)
//! and [`kubectl_write_scope`](ou_kubectl_policy::kubectl_write_scope), the code
//! `oneuptime-runner` enforces too, so `oneuptime-agent --collector=k8s-ai` enforces
//! the exact same security policy (including duplicate-key-preserving `JsJson` patch parsing,
//! probe SSRF host blocking, `--type=merge` wholesale container list blocking, null/non-object
//! pod-spec replacement blocking, and JSON patch `from`/`add` checks) and exact Node refusal
//! messages as `oneuptime-runner`.

pub use ou_kubectl_policy::kubectl_policy::{
    evaluate_args, render_display_command, KubectlCommandTier, KubectlPolicyResult,
};
pub use ou_kubectl_policy::kubectl_write_scope::{
    get_cluster_scoped_kind, get_flag_arity, get_refusal, resolve_namespaces, resolve_targets,
    KubectlFlagArity, KubectlNamespaceResolution, KubectlWriteScopeInput,
    KubectlWriteScopeNamespaceSource, KubectlWriteScopeRefusal, KubectlWriteScopeRefusalCode,
    KubectlWriteTargets,
};
pub use ou_kubectl_policy::{KubectlArgvGuard, KUBECTL_DENIED_LONG_FLAGS};

/// Alias for [`KubectlWriteScopeInput`] kept for callers in `ou-agent`.
pub type WriteScopeInput<'a> = KubectlWriteScopeInput<'a>;

/// Alias for [`KubectlWriteScopeRefusalCode`] kept for callers in `ou-agent`.
pub type WriteScopeRefusalCode = KubectlWriteScopeRefusalCode;

/// Namespace-scoped thin facade around [`evaluate_args`].
#[derive(Debug, Clone, Copy)]
pub struct KubectlPolicy;

impl KubectlPolicy {
    /// Evaluates a kubectl argv using `ou-kubectl-policy`'s exact port of Node's `KubectlPolicy.evaluateArgs`.
    pub fn evaluate_args(raw_args: &[String]) -> KubectlPolicyResult {
        evaluate_args(raw_args)
    }
}

/// Thin facade around [`get_refusal`].
#[derive(Debug, Clone, Copy)]
pub struct KubectlWriteScope;

impl KubectlWriteScope {
    /// Evaluates write scope using `ou-kubectl-policy`'s exact port of Node's `KubectlWriteScope.getRefusal`.
    pub fn get_refusal(input: &KubectlWriteScopeInput<'_>) -> Option<KubectlWriteScopeRefusal> {
        get_refusal(input)
    }
}

/// Re-words a Runner-oriented `KubectlWriteScope` refusal message for the Kubernetes AI agent,
/// matching Node's `rewordScopeRefusalForAgent` (`agents/KubernetesAIAgent/KubectlExecutor.ts`).
pub fn reword_scope_refusal_for_agent(reason: &str) -> String {
    let s = replace_whole_word(reason, "This Runner", "This agent");
    let s = replace_whole_word(&s, "this Runner", "this agent");
    s.replace("aiAccess.remediation.", "aiAgent.remediation.")
        .replace(
            "ONEUPTIME_RUNNER_POD_NAMESPACE",
            "ONEUPTIME_AI_AGENT_POD_NAMESPACE",
        )
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn replace_whole_word(text: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return text.to_string();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    while let Some(rel) = text[cursor..].find(needle) {
        let start = cursor + rel;
        let end = start + needle.len();
        let before_ok = start == 0 || !is_word_byte(bytes[start - 1]);
        let after_ok = end == bytes.len() || !is_word_byte(bytes[end]);
        if before_ok && after_ok {
            out.push_str(&text[cursor..start]);
            out.push_str(replacement);
            cursor = end;
        } else {
            out.push_str(&text[cursor..end]);
            cursor = end;
        }
    }
    out.push_str(&text[cursor..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    /// The tier and reason Node's `KubectlPolicy.evaluateArgs` gave each argv
    /// (`ou-runbook/fixtures/node_kubectl_policy.json`), and the argv guard's
    /// refusals: the collector judges an argv as the Runner does.
    #[test]
    fn judges_an_argv_as_nodes_policy_and_argv_guard_do() {
        let nodes: &[(&[&str], KubectlCommandTier, &str)] = &[
            (
                &["get", "pods", "-A", "-n", "web"],
                KubectlCommandTier::Read,
                "kubectl get only reads the cluster",
            ),
            (
                &["delete", "po", "x", "-n", "web"],
                KubectlCommandTier::SafeWrite,
                "deleting one named pod is a bounded change: its controller recreates it",
            ),
            (
                &["drain"],
                KubectlCommandTier::RiskyWrite,
                "kubectl drain evicts every pod on the node, in every namespace (kube-system and the OneUptime agent's own included), so a human always approves it",
            ),
            (
                &["delete", "pods", "--all", "-n", "web"],
                KubectlCommandTier::Denied,
                "kubectl delete --all is not allowed",
            ),
            (
                &["get", "secret"],
                KubectlCommandTier::Denied,
                "kubectl get on Secret objects is never allowed for OneUptime AI: it never reads, changes or deletes Secrets, whose values would otherwise reach the model and the job record (describe the workload that uses the Secret instead)",
            ),
        ];
        for (argv, tier, reason) in nodes {
            let judged = KubectlPolicy::evaluate_args(&s(argv));
            assert_eq!(
                (judged.tier, judged.reason.as_str()),
                (*tier, *reason),
                "{argv:?}"
            );
        }

        assert_eq!(
            KubectlArgvGuard::get_refusal_reason(&s(&["get", "pods", "--kubeconfig=/etc/shadow"])),
            Some("the --kubeconfig flag is not allowed on this Runner (OneUptime AI may only use the cluster access this Runner was given, and kubectl may never read or write files on the Runner's host, use another identity, or issue raw API requests)".to_string())
        );
        assert_eq!(
            KubectlArgvGuard::get_refusal_reason(&s(&[
                "get",
                "pods",
                "-o",
                "jsonpath-file=/var/run/secrets/token"
            ])),
            Some("the output format \"jsonpath-file=/var/run/secrets/token\" reads a template file from the Runner's host and echoes its contents; only inline output formats (json, yaml, wide, name, jsonpath=..., custom-columns=..., go-template=...) are allowed".to_string())
        );
        // kubectl explain --recursive reads no file: Node lets it through.
        assert_eq!(
            KubectlArgvGuard::get_refusal_reason(&s(&["explain", "pod", "--recursive"])),
            None
        );
        assert_eq!(
            KubectlArgvGuard::get_refusal_reason(&s(&["get", "pods", "-n", "app"])),
            None
        );
    }

    #[test]
    fn denies_probe_ssrf_http_get_and_tcp_socket_host() {
        let http_probe = KubectlPolicy::evaluate_args(&s(&[
            "patch",
            "deployment/api",
            "-n",
            "app",
            "-p",
            r#"{"spec":{"template":{"spec":{"containers":[{"name":"api","livenessProbe":{"httpGet":{"host":"169.254.169.254","port":80,"path":"/latest/meta-data/"}}}]}}}}"#,
        ]));
        assert_eq!(http_probe.tier, KubectlCommandTier::Denied);
        assert!(
            http_probe.reason.contains("host") || http_probe.reason.contains("httpGet"),
            "unexpected reason: {}",
            http_probe.reason
        );

        let tcp_probe = KubectlPolicy::evaluate_args(&s(&[
            "patch",
            "deployment/api",
            "-n",
            "app",
            "-p",
            r#"{"spec":{"template":{"spec":{"containers":[{"name":"api","readinessProbe":{"tcpSocket":{"host":"10.0.0.1","port":6379}}}]}}}}"#,
        ]));
        assert_eq!(tcp_probe.tier, KubectlCommandTier::Denied);
    }

    #[test]
    fn denies_merge_patch_wholesale_containers_replacement() {
        let res = KubectlPolicy::evaluate_args(&s(&[
            "patch",
            "deployment/api",
            "-n",
            "app",
            "--type=merge",
            "-p",
            r#"{"spec":{"template":{"spec":{"containers":[{"name":"api","image":"nginx:1.25"}]}}}}"#,
        ]));
        assert_eq!(res.tier, KubectlCommandTier::Denied);
        assert!(
            res.reason.contains("securityContext") || res.reason.contains("replaces"),
            "unexpected reason: {}",
            res.reason
        );
    }

    #[test]
    fn denies_null_or_non_object_pod_spec_replacement_and_json_patch_overwrites() {
        let null_spec = KubectlPolicy::evaluate_args(&s(&[
            "patch",
            "deployment/api",
            "-n",
            "app",
            "--type=merge",
            "-p",
            r#"{"spec":{"template":{"spec":null}}}"#,
        ]));
        assert_eq!(null_spec.tier, KubectlCommandTier::Denied);

        let json_patch_add = KubectlPolicy::evaluate_args(&s(&[
            "patch",
            "deployment/api",
            "-n",
            "app",
            "--type=json",
            "-p",
            r#"[{"op":"add","path":"/spec/template/spec","value":{"containers":[{"name":"x","image":"busybox"}]}}]"#,
        ]));
        assert_eq!(json_patch_add.tier, KubectlCommandTier::Denied);

        let json_patch_move = KubectlPolicy::evaluate_args(&s(&[
            "patch",
            "deployment/api",
            "-n",
            "app",
            "--type=json",
            "-p",
            r#"[{"op":"copy","from":"/spec/template/metadata","path":"/spec/template/spec/containers/0/securityContext"}]"#,
        ]));
        assert_eq!(json_patch_move.tier, KubectlCommandTier::Denied);
    }

    #[test]
    fn duplicate_json_keys_follow_js_json_last_wins_semantics() {
        // Last duplicate key sets privileged=true -> must be Denied.
        let last_wins_bad = KubectlPolicy::evaluate_args(&s(&[
            "patch",
            "deployment/api",
            "-n",
            "app",
            "-p",
            r#"{"spec":{"template":{"spec":{"containers":[{"name":"api","securityContext":{"privileged":false,"privileged":true}}]}}}}"#,
        ]));
        assert_eq!(last_wins_bad.tier, KubectlCommandTier::Denied);

        // Even mentioning securityContext is denied by policy, and duplicate key for safe field
        // vs unsafe field at same object level respects JS JSON parsing.
        let dup_spec = KubectlPolicy::evaluate_args(&s(&[
            "patch",
            "deployment/api",
            "-n",
            "app",
            "-p",
            r#"{"spec":{"replicas":2},"spec":{"template":{"spec":{"hostNetwork":true}}}}"#,
        ]));
        assert_eq!(dup_spec.tier, KubectlCommandTier::Denied);
    }

    #[test]
    fn uses_exact_node_wording_on_policy_and_reworded_write_scope() {
        let secret = KubectlPolicy::evaluate_args(&s(&["get", "secret", "s1"]));
        assert_eq!(secret.tier, KubectlCommandTier::Denied);
        assert_eq!(
            secret.reason,
            "kubectl get on Secret objects is never allowed for OneUptime AI: it never reads, changes or deletes Secrets, whose values would otherwise reach the model and the job record (describe the workload that uses the Secret instead)"
        );

        let own_ns_cmd =
            KubectlPolicy::evaluate_args(&s(&["delete", "pod", "agent-0", "-n", "oneuptime"]));
        let refusal = KubectlWriteScope::get_refusal(&WriteScopeInput {
            command: &own_ns_cmd,
            write_namespaces: &s(&["app"]),
            pod_namespace: Some("oneuptime"),
            allow_node_operations: false,
            uses_credential: false,
        });
        assert!(refusal.is_some(), "expected own-namespace write refusal");
        if let Some(refusal) = refusal {
            assert_eq!(refusal.code, WriteScopeRefusalCode::OwnNamespace);
            let reworded = reword_scope_refusal_for_agent(&refusal.reason);
            assert!(!reworded.contains("this Runner"));
            assert!(!reworded.contains("This Runner"));
            assert!(!reworded.contains("aiAccess.remediation."));
            assert!(!reworded.contains("ONEUPTIME_RUNNER_POD_NAMESPACE"));
            assert!(reworded.contains("this agent") || reworded.contains("This agent"));
        }
    }

    #[test]
    fn reword_scope_refusal_respects_word_boundaries() {
        let input = "This Runner refuses writes here; this Runner checks aiAccess.remediation.namespaces and ONEUPTIME_RUNNER_POD_NAMESPACE (not This RunnerX).";
        let got = reword_scope_refusal_for_agent(input);
        assert_eq!(
            got,
            "This agent refuses writes here; this agent checks aiAgent.remediation.namespaces and ONEUPTIME_AI_AGENT_POD_NAMESPACE (not This RunnerX)."
        );
    }
}
