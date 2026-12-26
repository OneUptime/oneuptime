//! What a person who decides on a playbook's step is told behind it, on the test PostgreSQL and
//! ClickHouse: the card in the mobile app (`POST /security-playbook-run/:runId/approval`) says
//! the evidence the step's messages in the chats and its email say.

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use chrono::Duration;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::workspace_messaging::{PlaybookApproval, WorkspaceMessaging};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_playbook_decision::PlatformPlaybookApprovalEvidenceReader;
use ou_domain_platform::security_protected_addresses::ProtectedAddresses;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore,
};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::common::{member_headers, router, send, TestResult};
use crate::detection_rules_pg_ch::{fresh_clickhouse, seed_project};
use crate::threat_intel_matches::{seed_feed, seed_indicators};

/// A block of two addresses that waits for approval, a third one left alone, on a case about an
/// address, a domain and a user: the run's id.
async fn a_block_that_waits(pool: &PgPool, project_id: Uuid) -> TestResult<Uuid> {
    let case_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCase" (
               "_id", "projectId", "title", "source", "entities", "securityCaseStatusId",
               "securityCasePriorityId", "version", "createdByActorType", "createdAt", "updatedAt"
           )
           SELECT $1, $2, 'Sign-ins from an address nobody knows', 'Manual', $3, status."_id",
                  priority."_id", 1, 'System', NOW(), NOW()
           FROM "SecurityCaseStatus" status, "SecurityCasePriority" priority
           WHERE status."projectId" = $2 AND status."isNewStatus"
             AND priority."projectId" = $2 AND priority."isMediumPriority""#,
    )
    .bind(case_id)
    .bind(project_id)
    .bind(json!([
        { "type": "IP Address", "value": "198.51.100.42" },
        { "type": "User", "value": "mallory" },
        { "type": "Domain", "value": "evil.example" },
        { "type": "IP Address", "value": "203.0.113.9" }
    ]))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityDetection" (
               "_id", "version", "projectId", "securityCaseId", "title", "source", "fingerprint",
               "ruleName", "matchedEvents", "createdAt", "updatedAt"
           ) VALUES (gen_random_uuid(), 1, $1, $2, 'Failed sign-ins', 'Detection Rule', 'fp-1',
                     'Failed sign-ins', $3, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(case_id)
    .bind(json!({ "outcomes": { "Rejected": 1, "Reached App": 2, "Errored": 1 } }))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybookRun" (
               "_id", "version", "projectId", "securityCaseId", "playbookName", "trigger",
               "status", "steps", "stepResults", "currentStepIndex", "createdByActorType",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, 'Block the attacker', 'Case Opened', 'Waiting for Approval',
                     $4, $5, 0, 'System', NOW(), NOW())"#,
    )
    .bind(run_id)
    .bind(project_id)
    .bind(case_id)
    .bind(json!([
        { "id": "block", "action": "Block Address", "requiresApproval": true, "config": {} }
    ]))
    .bind(json!([{
        "stepId": "block",
        "action": "Block Address",
        "status": "Waiting for Approval",
        "targets": [
            { "type": "IP Address", "value": "198.51.100.42", "reason": "On the Case", "state": "Proposed" },
            { "type": "IP Address", "value": "203.0.113.9", "reason": "Threat Intel", "state": "Proposed" },
            { "type": "IP Address", "value": "192.0.2.1", "reason": "On the Case", "state": "Protected" }
        ]
    }]))
    .execute(pool)
    .await?;
    Ok(run_id)
}

/// The app is told what threat intel knows of the case, without the address the step names it
/// for already, and that the addresses to block are none of the project's own: every line of the
/// chats' message and the email, in their order (#19465).
#[tokio::test]
async fn the_app_is_told_the_evidence_the_chats_are() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let project_id = seed_project(&pool).await?.project_id;
    let feed_id = seed_feed(&pool, project_id, "Known bad", [false; 4]).await?;
    let known = Duration::days(2);
    seed_indicators(
        &clickhouse,
        project_id,
        feed_id,
        &[
            ("ipv4-addr", "198.51.100.42", 95, false, known),
            ("ipv4-addr", "203.0.113.9", 95, false, known),
            ("domain-name", "evil.example", 80, false, known),
            ("domain-name", "elsewhere.example", 80, false, known),
        ],
    )
    .await?;
    let run_id = a_block_that_waits(&pool, project_id).await?;

    let config = PlatformConfig::default();
    let store = PgPlatformStore::new(pool.clone(), &config).with_clickhouse(clickhouse.clone());
    let app = router(Arc::new(PlatformDomainState::with_components(
        config,
        Arc::new(store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    )));
    let approver = Uuid::new_v4().to_string();
    let project = project_id.to_string();
    let answer = send(
        &app,
        Method::POST,
        &format!("/api/security-playbook-run/{run_id}/approval"),
        &member_headers(&approver, &project, "SecurityMember"),
        None,
    )
    .await?;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text()?);
    let card: Value = answer.json()?;
    assert_eq!(card["standing"], "Waiting", "{card}");
    assert_eq!(
        card["evidence"],
        json!([
            "4 requests behind the case: Turned away: 1, Reached the app: 2, and Errored: 1",
            "Known to threat intel: 198.51.100.42 and evil.example",
            "Nothing it acts on is on your protected list.",
            "Not one of your addresses: 198.51.100.42 and 203.0.113.9"
        ])
    );

    // The message in the chats and the email of the same approval.
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let protected = Arc::new(ProtectedAddresses::new(
        pool.clone(),
        String::new(),
        SsrfPolicy::default(),
    ));
    let rendered = LiveWorkspaceMessaging::new(pool, service, "https://app.example.com")
        .with_playbook_approval_evidence(Arc::new(PlatformPlaybookApprovalEvidenceReader::new(
            Some(clickhouse),
            protected,
        )))
        .render_playbook_approval(
            &PlaybookApproval {
                project_id: project,
                run_id: run_id.to_string(),
                step_index: 0,
            },
            &["en"],
        )
        .await
        .ok_or("the approval was not written for the chats")?;
    assert_eq!(card["evidence"], json!(rendered.email.evidence));
    Ok(())
}
