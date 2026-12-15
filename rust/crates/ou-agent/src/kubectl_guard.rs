//! Kubectl command guard, policy, and write-scope enforcement for `ou-agent`.
//!
//! Delegates directly to `ou-runbook`'s [`KubectlArgvGuard`], [`ou_runbook::kubectl_policy`],
//! and [`ou_runbook::kubectl_write_scope`] so `oneuptime-agent --collector=k8s-ai` enforces
//! the exact same security policy (including duplicate-key-preserving `JsJson` patch parsing,
//! probe SSRF host blocking, `--type=merge` wholesale container list blocking, null/non-object
//! pod-spec replacement blocking, and JSON patch `from`/`add` checks) and exact Node refusal
//! messages as `oneuptime-runner`.

pub use ou_runbook::kubectl_policy::{
    evaluate_args, render_display_command, KubectlCommandTier, KubectlPolicyResult,
};
pub use ou_runbook::kubectl_write_scope::{
    get_cluster_scoped_kind, get_flag_arity, get_refusal, resolve_namespaces, resolve_targets,
    KubectlFlagArity, KubectlNamespaceResolution, KubectlWriteScopeInput,
    KubectlWriteScopeNamespaceSource, KubectlWriteScopeRefusal, KubectlWriteScopeRefusalCode,
    KubectlWriteTargets,
};
pub use ou_runbook::{KubectlArgvGuard, KUBECTL_DENIED_LONG_FLAGS};

/// Alias for [`KubectlWriteScopeInput`] kept for callers in `ou-agent`.
pub type WriteScopeInput<'a> = KubectlWriteScopeInput<'a>;

/// Alias for [`KubectlWriteScopeRefusalCode`] kept for callers in `ou-agent`.
pub type WriteScopeRefusalCode = KubectlWriteScopeRefusalCode;

/// Namespace-scoped thin facade around [`ou_runbook::kubectl_policy::evaluate_args`].
#[derive(Debug, Clone, Copy)]
pub struct KubectlPolicy;

impl KubectlPolicy {
    /// Evaluates a kubectl argv using `ou-runbook`'s exact port of Node's `KubectlPolicy.evaluateArgs`.
    pub fn evaluate_args(raw_args: &[String]) -> KubectlPolicyResult {
        evaluate_args(raw_args)
    }
}

/// Thin facade around [`ou_runbook::kubectl_write_scope::get_refusal`].
#[derive(Debug, Clone, Copy)]
pub struct KubectlWriteScope;

impl KubectlWriteScope {
    /// Evaluates write scope using `ou-runbook`'s exact port of Node's `KubectlWriteScope.getRefusal`.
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

    #[test]
    fn delegates_identically_to_ou_runbook_policy_and_guard() {
        let cases: &[&[&str]] = &[
            &["get", "pods", "-n", "app"],
            &["get", "secret", "db-creds", "-n", "app"],
            &["delete", "pod", "web-1", "-n", "app"],
            &["rollout", "restart", "deployment/web", "-n", "app"],
            &["drain", "node-1", "--ignore-daemonsets"],
            &["get", "pods", "--kubeconfig=/etc/shadow"],
            &["get", "pods", "-o", "jsonpath-file=/var/run/secrets/token"],
            &["explain", "pod", "--recursive"],
            &["delete", "namespace", "app"],
            &[
                "label",
                "ns/app",
                "pod-security.kubernetes.io/enforce=privileged",
            ],
        ];
        for argv in cases {
            let args = s(argv);
            assert_eq!(
                KubectlArgvGuard::get_refusal_reason(&args),
                ou_runbook::KubectlArgvGuard::get_refusal_reason(&args),
            );
            assert_eq!(
                KubectlPolicy::evaluate_args(&args),
                ou_runbook::kubectl_policy::evaluate_args(&args),
            );
        }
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
            ou_runbook::kubectl_policy::evaluate_args(&s(&["get", "secret", "s1"])).reason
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
