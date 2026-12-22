//! What a saving's pull request starts in Code (#14929): OneUptime AI's Code tasks
//! (`ou_ai::code_task`), as the core domain's cloud savings ask for them
//! (`ou_domain_core::cloud_savings::code_fix::SavingsCodeTasks`).

use async_trait::async_trait;
use ou_ai::code_task::CodeTaskApiState;
use ou_code_host::declared_code::{best, DeclaredCode, DeclaredResource};
use ou_db_pg::InteractionProps;
use ou_domain_core::cloud_savings::code_fix::SavingsCodeTasks;
use ou_domain_core::DomainError;
use serde_json::{Map, Value};
use std::sync::Arc;
use uuid::Uuid;

/// Code's tasks, through the state its own routes run on.
pub struct SavingsCode(pub Arc<CodeTaskApiState>);

impl std::fmt::Debug for SavingsCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SavingsCode").finish_non_exhaustive()
    }
}

#[async_trait]
impl SavingsCodeTasks for SavingsCode {
    async fn declaring_repository(
        &self,
        project_id: Uuid,
        declared: &DeclaredCode,
        resource_name: &str,
        tags: &Map<String, Value>,
    ) -> Result<Option<(Uuid, String)>, DomainError> {
        let candidates = self
            .0
            .declared_code_candidates(
                project_id,
                declared,
                DeclaredResource {
                    name: resource_name,
                    tags,
                    additional_names: &[],
                },
            )
            .await?;
        Ok(best(&candidates).and_then(|candidate| {
            Uuid::parse_str(&candidate.repository.id)
                .ok()
                .map(|id| (id, candidate.repository.full_name()))
        }))
    }

    async fn start(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        repository_id: Uuid,
        message: &str,
    ) -> Result<(Uuid, String), DomainError> {
        Ok(self
            .0
            .start_task(props, project_id, repository_id, message)
            .await?)
    }
}
