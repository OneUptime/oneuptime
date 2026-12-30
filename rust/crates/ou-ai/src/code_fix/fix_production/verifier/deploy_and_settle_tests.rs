use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::Utc;
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpErrorKind, CodeHostHttpRequest, CodeHostHttpResponse,
    CodeHostTransport,
};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::Map;
use uuid::Uuid;

use super::super::super::check::FixProductionStatus;
use super::super::{
    CodeHosts, FixProductionVerifier, FixRepository, FollowedFix, VerifierRun, VerifyReport,
};

#[derive(Debug)]
struct MockHostTransport {
    responses: Mutex<Vec<Result<CodeHostHttpResponse, CodeHostHttpError>>>,
}

impl MockHostTransport {
    fn new(responses: Vec<Result<CodeHostHttpResponse, CodeHostHttpError>>) -> Self {
        Self {
            responses: Mutex::new(responses),
        }
    }
}

#[async_trait]
impl CodeHostTransport for MockHostTransport {
    async fn send(
        &self,
        _request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let mut guard = self
            .responses
            .lock()
            .map_err(|_| CodeHostHttpError::new(CodeHostHttpErrorKind::Unavailable, "poisoned"))?;
        if guard.is_empty() {
            return Err(CodeHostHttpError::new(
                CodeHostHttpErrorKind::BadResponse,
                "exhausted",
            ));
        }
        guard.remove(0)
    }
}

#[tokio::test]
async fn deploy_and_settle_covers_write_linked_fix_verdict_and_compare_on_code_host(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;

    let project_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    let conn_id = Uuid::new_v4();
    let pr_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, $2, $2, 1, 'Deploy Settle Test', $3)"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(format!("ds-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "CodeRepositoryConnection" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "provider",
               "hostUrl", "accountLogin", "credentials", "isReachableFromServer"
           ) VALUES ($1, $2, $2, 1, $3, 'GitLab', 'https://gitlab.example.com', 'bot', $4::jsonb, TRUE)"#,
    )
    .bind(conn_id)
    .bind(now)
    .bind(project_id)
    .bind(serde_json::json!({"token": "glpat-test-token"}))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug",
               "organizationName", "repositoryName", "repositoryHostedAt",
               "codeRepositoryConnectionId", "gitLabProjectId"
           ) VALUES ($1, $2, $2, 1, $3, 'api', 'api', 'acme', 'api', 'GitLab', $4, '12345')"#,
    )
    .bind(repo_id)
    .bind(now)
    .bind(project_id)
    .bind(conn_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "codeRepositoryId",
               "title", "pullRequestNumber", "pullRequestState", "headRefName",
               "baseRefName", "productionStatus", "productionStatusAt"
           ) VALUES ($1, $2, $2, 1, $3, $4, 'Fix crash', 5, 'merged', 'fix/1', 'main', 'Watching', $2)"#,
    )
    .bind(pr_id)
    .bind(now)
    .bind(project_id)
    .bind(repo_id)
    .execute(&pool)
    .await?;

    let transport = Arc::new(MockHostTransport::new(vec![
        // 1st compare: from=containing&to=commit with empty commits -> true ("ahead")
        Ok(CodeHostHttpResponse::new(
            200,
            r#"{"commit":null,"commits":[]}"#.to_string(),
            BTreeMap::new(),
        )),
        // 2nd compare: non-empty commits -> false ("diverged")
        Ok(CodeHostHttpResponse::new(
            200,
            r#"{"commit":{"id":"bbbb"},"commits":[{"id":"aaaa"}]}"#.to_string(),
            BTreeMap::new(),
        )),
        // 3rd compare: NotFound -> remembered "" and returns None
        Err(CodeHostHttpError::new(
            CodeHostHttpErrorKind::NotFound,
            "missing commit",
        )),
        // 4th compare: BadResponse error -> inserted into failed_compares
        Err(CodeHostHttpError::new(
            CodeHostHttpErrorKind::BadResponse,
            "malformed response",
        )),
    ]));

    let code_hosts = CodeHosts::new(Arc::clone(&service), transport);
    let verifier = FixProductionVerifier::new(pool.clone(), Arc::clone(&service), ch)
        .with_code_hosts(code_hosts);

    assert!(format!("{verifier:?}").contains("FixProductionVerifier"));
    let _ = verifier.pool();
    let _ = verifier.db();
    let _ = verifier.clickhouse();

    let mut fix = FollowedFix {
        id: pr_id,
        project_id,
        ai_run_id: None,
        data_security_issue_id: None,
        created_by_user_id: None,
        code_repository_id: Some(repo_id),
        created_at: Some(now),
        merge_commit_sha: Some("aaaa".to_string()),
        merged_at: Some(now),
        production_status: Some("Watching".to_string()),
        production_status_at: Some(now),
        production_summary: None,
        production_check: Some("Exception".to_string()),
        production_baseline: Map::new(),
        pull_request_number: Some(5),
        pull_request_url: None,
        deployed_at: None,
        deployed_version: None,
        deployed_commit_sha: None,
        repo_organization_name: None,
        repo_name: None,
        repository: Some(FixRepository {
            id: repo_id,
            project_id: Some(project_id),
            hosted_at: Some("GitLab".to_string()),
            organization_name: Some("acme".to_string()),
            repository_name: Some("api".to_string()),
            github_app_installation_id: None,
        }),
        linked_fix_shown_written: false,
    };
    assert_eq!(
        fix.repository_name(),
        Some(("acme".to_string(), "api".to_string()))
    );

    // Exercise write_linked_fix_verdict (non-linked AI PR branch)
    verifier
        .write_linked_fix_verdict(
            &mut fix,
            FixProductionStatus::Unverifiable,
            "Baseline unreadable",
            now,
        )
        .await?;
    assert_eq!(fix.production_status.as_deref(), Some("Unverifiable"));
    assert_eq!(
        fix.production_summary.as_deref(),
        Some("Baseline unreadable")
    );

    // Exercise compare_on_code_host across ahead / diverged / NotFound / Network
    let mut run = VerifierRun::new(now);
    assert!(format!("{run:?}").contains("VerifierRun"));
    let c1 = verifier
        .compare_on_code_host(&fix, "aaaa", "bbbb", "k1", &mut run)
        .await;
    assert_eq!(c1.as_deref(), Some("ahead"));

    let c2 = verifier
        .compare_on_code_host(&fix, "aaaa", "cccc", "k2", &mut run)
        .await;
    assert_eq!(c2.as_deref(), Some("diverged"));

    let c3 = verifier
        .compare_on_code_host(&fix, "aaaa", "dddd", "k3", &mut run)
        .await;
    assert_eq!(c3, None);

    let c4 = verifier
        .compare_on_code_host(&fix, "aaaa", "eeee", "k4", &mut run)
        .await;
    assert_eq!(c4, None);
    assert!(run.failed_compares.contains("k4"));

    let report = VerifyReport {
        due: 5,
        checked: 3,
        failed: 1,
        not_checked_here: 1,
        stopped_at_deadline: true,
    };
    assert!(report.summary().contains("checked 3 of 5"));

    // Exercise count_occurrences with 2+ fingerprints (IN (...) SQL path) AND version filter!
    let multi_err = verifier
        .count_occurrences(
            project_id,
            &["fp-1".to_string(), "fp-2".to_string()],
            now - chrono::Duration::hours(2),
            now,
            Some("v1.2.3"),
        )
        .await;
    assert!(multi_err.is_err());

    Ok(())
}
