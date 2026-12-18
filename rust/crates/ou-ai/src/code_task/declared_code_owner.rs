//! Which of a project's repositories AI can work in declares a cloud resource
//! (`DeclaredCodeOwner.findCandidates`): each ranked by what points to it
//! ([`ou_code_host::declared_code::rank`]), its tree read on its main branch as OneUptime.

use ou_code_host::declared_code::{
    rank, DeclaredCode, DeclaredCodeOwnerCandidate, DeclaredResource, DeclaringRepository,
};
use ou_db_pg::{DbError, InteractionProps};
use uuid::Uuid;

use super::readiness::resolvable_repositories;
use super::CodeTaskApiState;

/// The branch a repository's tree is read on when it names none (`getRepositoryTreePaths`).
const FALLBACK_BRANCH: &str = "main";

/// The project's repositories AI can work in, ranked for `resource`, the likeliest first.
pub(crate) async fn find_candidates(
    state: &CodeTaskApiState,
    project_id: Uuid,
    declared: &DeclaredCode,
    resource: DeclaredResource<'_>,
) -> Result<Vec<DeclaredCodeOwnerCandidate>, DbError> {
    let repositories: Vec<DeclaringRepository> =
        resolvable_repositories(&state.db, &state.pool, project_id)
            .await?
            .into_iter()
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
