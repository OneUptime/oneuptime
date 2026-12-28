//! What the tests of the workflow's backends share: a project with somebody to page, in a
//! database with every model hook the app registers, and runs of a workflow of it.

use ou_db_pg::UserPermission;
use ou_workflow::principal::{RunAsGrant, RunAsKind};
use ou_workflow::{RunPrincipal, WorkflowRunAs};
use sqlx::PgPool;
use uuid::Uuid;

use crate::test_server::TestServer;

pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub(super) const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
pub(super) const ADA: &str = "22222222-2222-4222-8222-222222222222";
pub(super) const TEAM: &str = "33333333-3333-4333-8333-333333333333";
/// "Disk full", which is Alert #8.
pub(super) const ALERT: &str = "44444444-4444-4444-8444-444444444444";
pub(super) const WORKFLOW: &str = "55555555-5555-4555-8555-555555555555";
/// The project's most severe alert severity, "Critical".
pub(super) const CRITICAL: &str = "77777777-7777-4777-8777-777777777777";

/// A project with Ada in a team of it, an alert, and the workflow "Page on-call".
pub(super) async fn seed(pool: &PgPool) -> TestResult {
    run_sql(
        pool,
        &format!(
            r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ('{ADA}', 'Ada Lovelace', 'ada@example.com', 'ada-1', 1, 'System', now(), now());
               INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ('{PROJECT}', 'Acme', 'acme-1', 1, 'System', now(), now());
               INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ('{TEAM}', '{PROJECT}', 'SRE', 'sre-1', 1, 'System', now(), now());
               INSERT INTO "TeamMember" ("_id", "teamId", "projectId", "userId", "hasAcceptedInvitation", "invitationAcceptedAt", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), '{TEAM}', '{PROJECT}', '{ADA}', true, now(), 1, 'System', now(), now());
               INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isCreatedState", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ('66666666-6666-4666-8666-666666666666', '{PROJECT}', 'Created', '#dc2626', 1, true, 1, 'System', now(), now());
               INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ('{CRITICAL}', '{PROJECT}', 'Critical', 'critical-1', '#dc2626', 1, 1, 'System', now(), now());
               INSERT INTO "Alert" ("_id", "projectId", "title", "alertNumber", "currentAlertStateId", "alertSeverityId", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ('{ALERT}', '{PROJECT}', 'Disk full', 8, '66666666-6666-4666-8666-666666666666', '{CRITICAL}', 1, 'System', now(), now());
               INSERT INTO "Workflow" ("_id", "projectId", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ('{WORKFLOW}', '{PROJECT}', 'Page on-call', 'page-on-call-1', 1, 'System', now(), now());"#
        ),
    )
    .await
}

/// Runs the statements of `sql`, which the tests write themselves.
pub(super) async fn run_sql(pool: &PgPool, sql: &str) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_string()))
        .execute(pool)
        .await?;
    Ok(())
}

/// A server with the seeded project; none to skip, where there is no database to test on.
pub(super) async fn seeded_server() -> TestResult<Option<TestServer>> {
    seeded_server_with(&[]).await
}

/// [`seeded_server`], with `settings` in its environment.
pub(super) async fn seeded_server_with(
    settings: &[(&str, &str)],
) -> TestResult<Option<TestServer>> {
    let Some(server) = TestServer::start(settings).await? else {
        return Ok(None);
    };
    seed(&server.pool).await?;
    Ok(Some(server))
}

/// A run of the workflow with the default permissions: a project admin's.
pub(super) fn run_by_default() -> RunPrincipal {
    RunPrincipal {
        project_id: PROJECT.to_string(),
        workflow_id: WORKFLOW.to_string(),
        workflow_name: Some("Page on-call".to_string()),
        ..RunPrincipal::default()
    }
}

/// [`run_by_default`], of a workflow of the project `project`.
pub(super) fn run_in(project: Uuid) -> RunPrincipal {
    RunPrincipal {
        project_id: project.to_string(),
        ..run_by_default()
    }
}

/// A run of the workflow with the project owner's permissions.
pub(super) fn run_as_the_owner() -> RunPrincipal {
    RunPrincipal {
        run_as: WorkflowRunAs::ProjectOwner,
        grant: Some(RunAsGrant {
            run_as: RunAsKind::ProjectOwner,
            ..RunAsGrant::default()
        }),
        ..run_by_default()
    }
}

/// A run of the workflow as a custom role of the project's that has `permissions` alone.
pub(super) fn run_as_a_role(permissions: Vec<UserPermission>) -> RunPrincipal {
    let role = "88888888-8888-4888-8888-888888888888";
    RunPrincipal {
        run_as: WorkflowRunAs::CustomRole {
            role_id: role.to_string(),
            role_name: Some("Reporter".to_string()),
            permissions: permissions.clone(),
        },
        grant: Some(RunAsGrant {
            run_as: RunAsKind::CustomRole,
            custom_role_id: Some(role.to_string()),
            custom_role_name: Some("Reporter".to_string()),
            role_permissions: permissions,
            ..RunAsGrant::default()
        }),
        ..run_by_default()
    }
}
