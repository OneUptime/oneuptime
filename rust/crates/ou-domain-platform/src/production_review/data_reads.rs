//! What a production review reads of the project's data ([`DataReads`]): the tables Data
//! Observability watches that a change's migrations and dbt models change, with what depends on
//! them ([`super::data_impact`], Node's `ProductionReviewDataImpact`), and the Sensitive data
//! section of its diff ([`super::sensitive_data::section`], Node's
//! `ProductionReviewSensitiveData`) with OneUptime AI's read of it ([`super::leak_review`],
//! Node's `PullRequestLeakReview`).
//!
//! Built once for the runner (`ProductionReviewRunner::with_data_reads`) with what the server
//! holds: its database and analytics, the runner's own scope of a repository's services and RUM
//! applications, the project's model, and the staging comparison - which reaches a customer's
//! database the way Data Observability's collection does, past the same host guard.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_ai::production_review::report::ProductionReviewDataImpactJson;
use ou_ai::production_review::runner::{
    DataReads, LeakFile, LeakReviewInput, LeakReviewResult, SensitiveDataInput,
};
use ou_ai::production_review::scope::ProductionReviewScope;
use ou_ai::production_review::sensitive_report::{
    ProductionReviewLeakJson, ProductionReviewSensitiveDataJson,
};
use ou_ai::ProjectLlm;
use ou_code_host::hosts::types::CodeHostChangedFile;
use ou_db_ch::ClickHouseClient;
use sqlx::PgPool;
use uuid::Uuid;

use super::data_impact::DataImpactReads;
use super::leak_review;
use super::sensitive_data::section::SensitiveDataSection;
use crate::data_observability::staging_comparison::StagingTableComparison;

/// The project's data, as a production review reads it.
pub struct ProductionReviewDataReads {
    data_impact: DataImpactReads,
    sensitive_data: SensitiveDataSection,
    llm: Arc<dyn ProjectLlm>,
}

impl std::fmt::Debug for ProductionReviewDataReads {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProductionReviewDataReads")
            .finish_non_exhaustive()
    }
}

impl ProductionReviewDataReads {
    /// `clickhouse` counts how often a service's queries name a changed column; without it the
    /// counts are left out. `scope` is the runner's own.
    pub fn new(
        pool: PgPool,
        clickhouse: Option<ClickHouseClient>,
        scope: Arc<ProductionReviewScope>,
        llm: Arc<dyn ProjectLlm>,
        staging: StagingTableComparison,
    ) -> Self {
        Self {
            data_impact: DataImpactReads::new(pool.clone(), clickhouse, staging),
            sensitive_data: SensitiveDataSection::new(pool, scope),
            llm,
        }
    }
}

#[async_trait]
impl DataReads for ProductionReviewDataReads {
    async fn data_impact(
        &self,
        project_id: Uuid,
        files: &[CodeHostChangedFile],
        service_ids: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<Vec<ProductionReviewDataImpactJson>, String> {
        self.data_impact
            .find(project_id, files, service_ids, now)
            .await
    }

    async fn sensitive_data(
        &self,
        input: SensitiveDataInput<'_>,
    ) -> Result<ProductionReviewSensitiveDataJson, String> {
        self.sensitive_data.find(input).await
    }

    fn leak_input_hash(
        &self,
        pull_request_title: &str,
        points: &[ProductionReviewLeakJson],
        files: &[LeakFile],
    ) -> String {
        leak_review::input_hash(pull_request_title, points, files)
    }

    async fn leak_review(&self, input: LeakReviewInput<'_>) -> LeakReviewResult {
        leak_review::read(self.llm.as_ref(), input).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_observability::collection::EgressDatabaseHostGuard;
    use crate::data_security::checks::check_of;
    use crate::data_security::risk::Sensitivity;
    use ou_ai::code_fix::telemetry_scope::RepositoryServices;
    use ou_ai::code_task::readiness::ResolvableRepository;
    use ou_ai::production_review::runner::{LeakReviewInput, RepositoryPrivacy};
    use ou_ai::production_review::scope::{RumApplicationFacts, ScopeReads};
    use ou_ai::production_review::sensitive_report::{
        infrastructure_severity, INFRASTRUCTURE_CHECK_SEVERITIES, INFRASTRUCTURE_LEAK_CHECK_IDS,
    };
    use ou_ai::store::{LlmLogRecord, LlmLogStatus};
    use ou_ai::{AiLogRequest, AiLogResponse};
    use ou_db_pg::DbError;

    #[derive(Debug)]
    struct StubProjectLlm;

    #[async_trait]
    impl ProjectLlm for StubProjectLlm {
        async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
            Ok(())
        }

        async fn execute_with_logging(
            &self,
            request: AiLogRequest,
        ) -> Result<AiLogResponse, DbError> {
            Ok(AiLogResponse {
                content: r#"{"readings":[]}"#.to_string(),
                tool_calls: None,
                stop_reason: None,
                reasoning: None,
                llm_log_id: Uuid::new_v4(),
                llm_log: LlmLogRecord::new(request.project_id, LlmLogStatus::Success),
            })
        }
    }

    struct EmptyScopeReads;

    #[async_trait]
    impl ScopeReads for EmptyScopeReads {
        async fn repository_services(
            &self,
            _project_id: Uuid,
            _code_repository_id: Uuid,
        ) -> Result<RepositoryServices, DbError> {
            Ok(RepositoryServices {
                repository: None,
                services: Vec::new(),
                gap: None,
            })
        }

        async fn resolvable_repositories(
            &self,
            _project_id: Uuid,
        ) -> Result<Vec<ResolvableRepository>, DbError> {
            Ok(Vec::new())
        }

        async fn rum_applications(
            &self,
            _project_id: Uuid,
        ) -> Result<Vec<RumApplicationFacts>, DbError> {
            Ok(Vec::new())
        }
    }

    struct PrivateRepo;

    #[async_trait]
    impl RepositoryPrivacy for PrivateRepo {
        async fn is_private(&self) -> bool {
            true
        }
    }

    /// A reader who may not read Data Security reads an infrastructure point at the severity its
    /// own sensitivity gives it (`ou_ai`'s `withoutProduction`), from a table of the catalog's
    /// severities that `ou_ai` keeps: it is the catalog's, every check and sensitivity.
    #[test]
    fn the_severities_a_reader_without_data_security_reads_are_the_catalogs() {
        assert_eq!(
            INFRASTRUCTURE_CHECK_SEVERITIES.len(),
            INFRASTRUCTURE_LEAK_CHECK_IDS.len()
        );
        for id in INFRASTRUCTURE_LEAK_CHECK_IDS {
            let check = check_of(id);
            assert!(check.is_some(), "{id} is no check of the catalog");
            for sensitivity in [
                Sensitivity::Restricted,
                Sensitivity::Confidential,
                Sensitivity::Internal,
                Sensitivity::Public,
            ] {
                assert_eq!(
                    infrastructure_severity(id, sensitivity.as_str()),
                    check
                        .and_then(|check| check.severity_on(sensitivity))
                        .map(|severity| severity.as_str()),
                    "{id} on {}",
                    sensitivity.as_str()
                );
            }
        }
    }

    #[tokio::test]
    async fn production_review_data_reads_delegates_all_methods_against_live_pg(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let scope = Arc::new(ProductionReviewScope::new(Arc::new(EmptyScopeReads)));
        let staging = StagingTableComparison::new(
            pool.clone(),
            Arc::new(EgressDatabaseHostGuard {
                block_private_addresses: false,
            }),
            "test-secret",
            None,
        );
        let reads = ProductionReviewDataReads::new(
            pool.clone(),
            None,
            scope,
            Arc::new(StubProjectLlm),
            staging,
        );
        assert!(format!("{reads:?}").contains("ProductionReviewDataReads"));

        let project_id = Uuid::new_v4();
        let impact = reads.data_impact(project_id, &[], &[], Utc::now()).await;
        assert_eq!(impact.ok().map(|v| v.len()), Some(0));

        let privacy = PrivateRepo;
        let sensitive = reads
            .sensitive_data(SensitiveDataInput {
                project_id,
                code_repository_id: Uuid::new_v4(),
                files: &[],
                services: &[],
                is_fail_on: false,
                now: Utc::now(),
                privacy: &privacy,
            })
            .await;
        assert!(sensitive.is_ok(), "sensitive_data failed: {sensitive:?}");

        let hash = reads.leak_input_hash("PR title", &[], &[]);
        assert_eq!(hash.len(), 64);

        let leak = reads
            .leak_review(LeakReviewInput {
                project_id,
                ai_run_id: Uuid::new_v4(),
                pull_request_title: "PR title",
                section: &ProductionReviewSensitiveDataJson::default(),
                files: &[],
                picked_llm_provider_id: None,
            })
            .await;
        assert!(leak.section.points.is_empty());
        Ok(())
    }
}
