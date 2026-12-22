//! Which of a project's repositories AI can work in declares a cloud resource
//! (`DeclaredCodeOwner.findCandidates`), or a Kubernetes workload a GitOps controller declares
//! (`findGitOpsCandidates`): each ranked by what points to it
//! ([`ou_code_host::declared_code::rank`]), its tree read on its main branch as OneUptime.

use std::collections::HashSet;

use ou_code_host::declared_code::{
    rank, DeclaredCode, DeclaredCodeKind, DeclaredCodeOwnerCandidate, DeclaredResource,
    DeclaringRepository,
};
use ou_db_pg::{DbError, InteractionProps};
use serde_json::{json, Map};
use uuid::Uuid;

use crate::auto_remediation::git_ops::{CommandGitOps, GitOpsController, RevertWatch};

use super::readiness::resolvable_repositories;
use super::CodeTaskApiState;

/// The branch a repository's tree is read on when it names none (`getRepositoryTreePaths`).
const FALLBACK_BRANCH: &str = "main";

/// Built-in Kubernetes namespaces too generic to tell a GitOps repository by a path named after
/// them (`GENERIC_KUBERNETES_NAMESPACES`).
const GENERIC_KUBERNETES_NAMESPACES: [&str; 6] = [
    "default",
    "kube-system",
    "kube-public",
    "kube-node-lease",
    "argocd",
    "flux-system",
];

/// The project's repositories AI can work in, ranked for `resource`, the likeliest first.
pub(crate) async fn find_candidates(
    state: &CodeTaskApiState,
    project_id: Uuid,
    declared: &DeclaredCode,
    resource: DeclaredResource<'_>,
) -> Result<Vec<DeclaredCodeOwnerCandidate>, DbError> {
    rank_repositories(state, project_id, declared, resource, None).await
}

/// The code a GitOps owner declares a workload in (`toGitOpsDeclaredCode`): its controller's
/// name, and its owner's.
pub(crate) fn git_ops_declared_code(git_ops: Option<&CommandGitOps>) -> DeclaredCode {
    let Some(owner) = git_ops else {
        return DeclaredCode {
            kind: DeclaredCodeKind::GitOps,
            name: "GitOps".to_string(),
            stack_name: None,
        };
    };
    let name = match owner.controller {
        GitOpsController::ArgoCd => "Argo CD",
        GitOpsController::Flux if owner.owner_kind == "HelmRelease" => "Flux HelmRelease",
        GitOpsController::Flux => "Flux",
        GitOpsController::Helm => "Helm",
    };
    DeclaredCode {
        kind: DeclaredCodeKind::GitOps,
        name: name.to_string(),
        stack_name: Some(owner.owner_name.clone()).filter(|name| !name.is_empty()),
    }
}

/// The project's repositories AI can work in - of `allowed`, when given - ranked for a
/// Kubernetes workload a GitOps controller declares (`findGitOpsCandidates`, `rankGitOps`): a
/// repository the workload's markers name first, then manifests, Helm values or Kustomize
/// overlays named after its owner, the workload or its namespace, then any GitOps code.
pub(crate) async fn find_git_ops_candidates(
    state: &CodeTaskApiState,
    project_id: Uuid,
    git_ops: Option<&CommandGitOps>,
    watch: Option<&RevertWatch>,
    allowed: Option<&HashSet<Uuid>>,
) -> Result<Vec<DeclaredCodeOwnerCandidate>, DbError> {
    let declared = git_ops_declared_code(git_ops);
    let mut tags = Map::new();
    if let Some(hint) = git_ops
        .and_then(|owner| owner.repository_hint.as_deref())
        .filter(|hint| !hint.is_empty())
    {
        tags.insert("repository".to_string(), json!(hint));
    }
    let workload = git_ops
        .map(|owner| owner.object_name.as_str())
        .filter(|name| !name.is_empty())
        .or_else(|| watch.map(|watch| watch.name.as_str()))
        .unwrap_or_default();
    let namespace = git_ops
        .map(|owner| owner.object_namespace.as_str())
        .filter(|namespace| !namespace.is_empty())
        .or_else(|| watch.map(|watch| watch.namespace.as_str()))
        .unwrap_or_default();
    let mut additional_names: Vec<String> = Vec::new();
    if !namespace.is_empty()
        && !GENERIC_KUBERNETES_NAMESPACES.contains(&namespace.trim().to_lowercase().as_str())
    {
        additional_names.push(namespace.to_string());
    }
    if let Some(watch) = watch.filter(|watch| !watch.name.is_empty() && watch.name != workload) {
        additional_names.push(watch.name.clone());
    }
    let resource = DeclaredResource {
        name: workload,
        tags: &tags,
        additional_names: &additional_names,
    };
    rank_repositories(state, project_id, &declared, resource, allowed).await
}

/// The project's repositories AI can work in - of `allowed`, when given - ranked for
/// `resource`, each tree read on its main branch as OneUptime.
async fn rank_repositories(
    state: &CodeTaskApiState,
    project_id: Uuid,
    declared: &DeclaredCode,
    resource: DeclaredResource<'_>,
    allowed: Option<&HashSet<Uuid>>,
) -> Result<Vec<DeclaredCodeOwnerCandidate>, DbError> {
    let repositories: Vec<DeclaringRepository> =
        resolvable_repositories(&state.db, &state.pool, project_id)
            .await?
            .into_iter()
            .filter(|repository| allowed.is_none_or(|allowed| allowed.contains(&repository.id)))
            .map(|repository| DeclaringRepository {
                id: repository.id.to_string(),
                name: repository.name,
                organization_name: repository.organization_name,
                repository_name: repository.repository_name,
            })
            .collect();
    let root = InteractionProps::root();
    let access = state.access(&root, project_id);
    let access = &access;
    let readers = &state.readers;
    Ok(rank(declared, resource, &repositories, |repository| {
        let id = Uuid::parse_str(&repository.id);
        async move {
            let id = id.map_err(|error| error.to_string())?;
            let repository = access
                .find_readable_repository(id)
                .await
                .map_err(|error| error.to_string())?
                .ok_or_else(|| "the repository is gone".to_string())?;
            let branch = repository
                .main_branch_name
                .clone()
                .filter(|branch| !branch.is_empty())
                .unwrap_or_else(|| FALLBACK_BRANCH.to_string());
            let mut reader = readers
                .reader(project_id, &repository)
                .await
                .map_err(|error| error.0)?;
            let tree = reader.tree(&branch).await.map_err(|error| error.0)?;
            Ok(tree.as_ref().clone())
        }
    })
    .await)
}

#[cfg(test)]
#[path = "declared_code_owner_tests.rs"]
mod coverage_tests;
