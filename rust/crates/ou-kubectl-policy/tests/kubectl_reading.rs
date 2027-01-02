//! That the policy and the write scope read a command as kubectl reads it. What each row says
//! kubectl changes is what kubectl v1.31.0 changed, run against an API server that answers every
//! request and writes down the changes.

use ou_kubectl_policy::kubectl_policy::evaluate_args;
use ou_kubectl_policy::kubectl_write_scope::{
    get_cluster_scoped_kind, get_refusal, resolve_targets, KubectlWriteScopeInput,
    KubectlWriteScopeRefusalCode as Code,
};
use ou_kubectl_policy::{named_object, tokenize, KubectlCommandTier as Tier, KubectlPolicyResult};

fn words(command: &str) -> Vec<String> {
    tokenize(command).unwrap_or_default()
}

fn policy(command: &str) -> KubectlPolicyResult {
    evaluate_args(&words(command))
}

/// Why a Runner that may only change the namespace `web` refuses `command`.
fn refusal(command: &str) -> Option<(Code, String)> {
    get_refusal(&KubectlWriteScopeInput {
        command: &policy(command),
        write_namespaces: &["web".to_string()],
        pod_namespace: Some("oneuptime-agent"),
        allow_node_operations: false,
        uses_credential: true,
    })
    .map(|refusal| (refusal.code, refusal.reason))
}

#[test]
fn a_word_that_names_no_object_hides_none_after_it() {
    // kubectl says that there is no such object, and changes the others.
    for (command, changed) in [
        ("label namespace web - kube-system team=a", "kube-system"),
        ("label namespace web =x kube-system team=a", "kube-system"),
        ("annotate ns web =x=y prod team=a", "prod"),
        ("annotate ns - prod team-", "prod"),
        ("label ns web - oneuptime-agent team=a", "oneuptime-agent"),
    ] {
        let refused = refusal(command);
        assert!(
            refused.as_ref().is_some_and(|(code, reason)| matches!(
                code,
                Code::OutsideScope | Code::OwnNamespace
            ) && reason.contains(changed)),
            "{command}: {refused:?}"
        );
    }
    assert_eq!(
        policy("label namespace web - kube-system team=a").protected_namespace,
        Some("kube-system".to_string())
    );
    for command in [
        "label pod web - api team=a -n web",
        "annotate deployment web =x api team=a -n web",
        // A custom kind of this name: only `set env` reads its standard input.
        "label env web - api team=a -n web",
    ] {
        let result = policy(command);
        assert_eq!(
            result.tier,
            Tier::RiskyWrite,
            "{command}: {}",
            result.reason
        );
        assert_eq!(named_object(&words(command)), None, "{command}");
    }
}

#[test]
fn an_update_ends_the_objects() {
    for (command, tier) in [
        ("label namespace web team=a old-", Tier::RiskyWrite),
        ("annotate pod web note=a=b -n web", Tier::SafeWrite),
        ("label pod web namespace/prod=x -n web", Tier::SafeWrite),
        ("annotate pod web note- -n web", Tier::SafeWrite),
        (
            "set image deployment/web '*=nginx:1.28' -n web",
            Tier::RiskyWrite,
        ),
        (
            "set env deployment/web LOG_LEVEL=debug OLD- -n web",
            Tier::RiskyWrite,
        ),
        // The variables come from the standard input.
        ("set env deployment/web - -n web", Tier::RiskyWrite),
    ] {
        let result = policy(command);
        assert_eq!(result.tier, tier, "{command}: {}", result.reason);
        assert_eq!(refusal(command), None, "{command}");
        assert_eq!(
            named_object(&words(command)).map(|object| object.name),
            Some("web".to_string()),
            "{command}"
        );
    }
}

#[test]
fn a_kind_is_read_in_the_letters_that_kubectl_reads_it_in() {
    // kubectl lowers each letter on its own: U+0130 is an "i" to it, and U+212A a "k".
    for (command, kind) in [
        ("delete clusterroleb\u{130}nding/web", "clusterrolebinding"),
        (
            "label val\u{130}datingwebhookconfiguration web team=a",
            "validatingwebhookconfiguration",
        ),
        (
            "annotate mutatingwebhoo\u{212a}configurations/web team=a",
            "mutatingwebhookconfiguration",
        ),
        (
            "patch customresourcedefinit\u{130}ons.apiextensions.k8s.io web -p '{}'",
            "customresourcedefinition",
        ),
    ] {
        let result = policy(command);
        assert_eq!(result.tier, Tier::Denied, "{command}: {}", result.reason);
        assert!(result.reason.contains(kind), "{command}: {}", result.reason);
    }
    for command in [
        "annotate \u{130}ngressclass/web team=a -n web",
        "annotate \u{130}ngressclass.networking web team=a -n web",
        "delete pr\u{130}orityclass web -n web",
    ] {
        let refused = refusal(command);
        assert!(
            refused
                .as_ref()
                .is_some_and(|(code, _)| *code == Code::ClusterScoped),
            "{command}: {refused:?}"
        );
    }
    // Any letter goes in a value.
    let command = "annotate pod/web city='\u{130}stanbul' -n web";
    assert_eq!(policy(command).tier, Tier::SafeWrite);
    assert_eq!(refusal(command), None);
}

#[test]
fn a_cluster_scoped_kind_is_read_in_every_way_to_write_it() {
    for (written, kind) in [
        ("node..", Some("node")),
        ("namespace..", Some("namespace")),
        ("ingressclasses.v1.", Some("ingressclass")),
        // A short name keeps no version when its group is written in full.
        ("sc.foo.storage.k8s.io", Some("storageclass")),
        ("pc.x.scheduling.k8s.io", Some("priorityclass")),
        (
            "csr.v1beta1.certificates.k8s.io",
            Some("certificatesigningrequest"),
        ),
        // kubectl reads this version as none.
        ("nodes.__internal.", Some("node")),
        ("Namespace.__internal.", Some("namespace")),
        (
            "storageclasses.__internal.storage.k8s.io",
            Some("storageclass"),
        ),
        ("storageclasses.__internal.stor", Some("storageclass")),
        ("sc.__internal.stor", Some("storageclass")),
        // kubectl finds none of these.
        ("sc.foo.storage", None),
        ("storageclasses.foo.storage.k8s.io", None),
        ("nodes.foo.", None),
        ("no.__internal.example.com", None),
        // A custom resource of the customer's own.
        ("nodes.example.com", None),
        ("sc.foo.example.com", None),
    ] {
        assert_eq!(get_cluster_scoped_kind(written), kind, "{written}");
    }
    assert!(resolve_targets(&words("annotate nodes.__internal. n1 team=a")).touches_nodes);
}

#[test]
fn every_body_of_a_patch_is_read() {
    const ORDINARY: &str = r#"{"spec":{"replicas":3}}"#;
    const FORBIDDEN: &str = r#"{"spec":{"template":{"spec":{"hostNetwork":true}}}}"#;
    // kubectl applies the last body it is given.
    for (first, second) in [("-p", "-p"), ("-p", "--patch"), ("--patch", "-p")] {
        for (bodies, tier) in [
            ([ORDINARY, ORDINARY], Tier::RiskyWrite),
            ([ORDINARY, FORBIDDEN], Tier::Denied),
            ([FORBIDDEN, ORDINARY], Tier::Denied),
        ] {
            let command = format!(
                "patch deployment/web -n web {first} '{}' {second}='{}'",
                bodies[0], bodies[1]
            );
            let result = policy(&command);
            assert_eq!(result.tier, tier, "{command}: {}", result.reason);
        }
    }
}
