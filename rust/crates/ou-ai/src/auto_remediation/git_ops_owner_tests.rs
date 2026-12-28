use ou_kubectl_policy::NamedObject;
use serde_json::json;

use super::super::git_ops::{CommandGitOps, GitOpsController};
use super::{owner_of, repository_hint, Owner};

fn target(verb: &str, subcommand: &str) -> NamedObject {
    NamedObject {
        verb: verb.to_string(),
        subcommand: subcommand.to_string(),
        raw_kind: "deploy".to_string(),
        kind: "deployment".to_string(),
        name: "web".to_string(),
    }
}

#[test]
fn owner_of_reads_flux_kustomize_helm_and_repository_hint() -> Result<(), Box<dyn std::error::Error>>
{
    let flux_kustomize = json!({
        "metadata": {
            "labels": {
                "kustomize.toolkit.fluxcd.io/name": "apps",
                "kustomize.toolkit.fluxcd.io/namespace": "flux-system",
                "gitops-repo": "github.com/acme/infra"
            }
        }
    });
    assert_eq!(
        repository_hint(&flux_kustomize).as_deref(),
        Some("github.com/acme/infra")
    );
    let found = owner_of(&flux_kustomize).ok_or("expected flux kustomize owner")?;
    assert_eq!(found.controller, GitOpsController::Flux);
    assert_eq!(found.kind, "Kustomization");
    assert_eq!(found.name, "apps");
    assert_eq!(found.namespace.as_deref(), Some("flux-system"));
    assert_eq!(
        found.repository_hint.as_deref(),
        Some("github.com/acme/infra")
    );

    let flux_manager = json!({
        "metadata": {
            "managedFields": [
                { "manager": "kustomize-controller", "fieldsV1": {} }
            ]
        }
    });
    let mgr_owner = owner_of(&flux_manager).ok_or("expected flux field manager owner")?;
    assert_eq!(mgr_owner.controller, GitOpsController::Flux);
    assert_eq!(mgr_owner.kind, "Kustomization");

    let bad_hint = json!({
        "metadata": {
            "annotations": {
                "repository": "has spaces not allowed"
            }
        }
    });
    assert!(repository_hint(&bad_hint).is_none());
    Ok(())
}

#[test]
fn of_change_covers_all_kubectl_verbs_and_subcommands() {
    let argo_owner = Owner {
        controller: GitOpsController::ArgoCd,
        kind: "Application",
        name: "shop".to_string(),
        namespace: Some("argocd".to_string()),
        evidence: "label argocd.argoproj.io/instance".to_string(),
        repository_hint: None,
    };
    let flux_owner = Owner {
        controller: GitOpsController::Flux,
        kind: "Kustomization",
        name: "shop".to_string(),
        namespace: None,
        evidence: "label kustomize.toolkit.fluxcd.io/name".to_string(),
        repository_hint: None,
    };
    let object = json!({ "metadata": {} });

    let cases: &[(&str, &str, &Owner, bool, &str)] = &[
        ("rollout", "pause", &flux_owner, true, "paused flag"),
        ("rollout", "pause", &argo_owner, false, "paused flag"),
        ("rollout", "resume", &argo_owner, false, "paused flag"),
        ("rollout", "undo", &argo_owner, true, "pod template"),
        ("set", "env", &argo_owner, true, "environment"),
        ("set", "resources", &argo_owner, true, "resources"),
        ("set", "", &argo_owner, true, "its fields"),
        ("set", "selector", &argo_owner, true, "its selector"),
        ("delete", "", &argo_owner, true, "deletes it"),
        ("label", "", &flux_owner, true, "a label"),
        ("label", "", &argo_owner, false, "does not declare"),
        ("annotate", "", &flux_owner, true, "an annotation"),
        ("annotate", "", &argo_owner, false, "does not declare"),
        ("create", "", &argo_owner, false, "does not track"),
        ("patch", "", &argo_owner, true, "fields it declares"),
    ];

    for (verb, sub, owner, puts_back, snippet) in cases {
        let facts = CommandGitOps::of_change(
            &target(verb, sub),
            &object,
            (*owner).clone(),
            (
                "deployment".to_string(),
                "web".to_string(),
                "default".to_string(),
            ),
        );
        assert_eq!(facts.puts_back, *puts_back, "for {verb}/{sub}");
        assert!(
            facts.summary.contains(snippet),
            "expected summary for {verb}/{sub} to contain {snippet:?}, got {:?}",
            facts.summary
        );
    }
}
