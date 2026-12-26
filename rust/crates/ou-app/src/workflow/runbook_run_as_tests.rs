//! Which runbooks a workflow's step "Run Runbook" starts, and for which incidents and alerts:
//! those that what the workflow runs as may run and finds.

use super::test_support::{
    run_as_a_role, run_as_the_owner, run_by_default, run_in, run_sql, seeded_server, TestResult,
    ALERT, PROJECT, WORKFLOW,
};
use super::PgWorkflowRunbookBackend;
use crate::test_server::TestServer;
use ou_db_pg::{PermissionScope, UserPermission};
use ou_workflow::{RunPrincipal, RunbookStartBackend, RunbookStartRequest, WorkflowError};
use uuid::Uuid;

const INCIDENT: &str = "99999999-9999-4999-8999-999999999991";
/// The runbook "Retry the refunds", with the label [`PAYMENTS`].
const REFUNDS: &str = "99999999-9999-4999-8999-999999999992";
/// The runbook "Rebuild the index", with another label.
const INDEX: &str = "99999999-9999-4999-8999-999999999993";
const PAYMENTS: &str = "99999999-9999-4999-8999-999999999911";

/// What a run without the permission is told, as everybody is who starts a runbook without it.
const MAY_NOT_RUN: &str = "You do not have permission to start runbook executions in this project.";

/// Incident #4, "API down", and two runbooks with a label each.
async fn seed_runbooks(server: &TestServer) -> TestResult {
    crate::workers::ensure_queue(&server.pool).await?;
    run_sql(
        &server.pool,
        &format!(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
               VALUES ('99999999-9999-4999-8999-999999999901', 1, '{PROJECT}', 'Open', 'open-1', '#dc2626', 1, true);
               INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ('99999999-9999-4999-8999-999999999902', 1, '{PROJECT}', 'Sev1', 'sev1-1', '#dc2626', 1);
               INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "incidentNumber", "currentIncidentStateId", "incidentSeverityId")
               VALUES ('{INCIDENT}', 1, '{PROJECT}', 'API down', 'api-down', 4, '99999999-9999-4999-8999-999999999901', '99999999-9999-4999-8999-999999999902');
               INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
               VALUES ('{PAYMENTS}', 1, '{PROJECT}', 'Payments', 'payments-1', '#000000'),
                      ('99999999-9999-4999-8999-999999999912', 1, '{PROJECT}', 'Search', 'search-1', '#000000');
               INSERT INTO "Runbook" ("_id", "version", "projectId", "name", "slug", "isEnabled", "steps")
               VALUES ('{REFUNDS}', 1, '{PROJECT}', 'Retry the refunds', 'refunds-1', true, '[{{"id": "one", "type": "Manual", "title": "Look", "order": 1}}]'),
                      ('{INDEX}', 1, '{PROJECT}', 'Rebuild the index', 'index-1', true, '[{{"id": "one", "type": "Manual", "title": "Look", "order": 1}}]');
               INSERT INTO "RunbookLabel" ("runbookId", "labelId")
               VALUES ('{REFUNDS}', '{PAYMENTS}'), ('{INDEX}', '99999999-9999-4999-8999-999999999912');"#
        ),
    )
    .await
}

fn backend(server: &TestServer) -> PgWorkflowRunbookBackend {
    PgWorkflowRunbookBackend::new(server.pool.clone(), server.database.service())
}

/// A start of `runbook`, for no record.
fn start_of(runbook: &str) -> RunbookStartRequest {
    RunbookStartRequest {
        project_id: PROJECT.to_string(),
        runbook_id: runbook.to_string(),
        workflow_id: WORKFLOW.to_string(),
        inputs: None,
        incident_id: None,
        alert_id: None,
    }
}

/// [`start_of`], for the incident `incident`.
fn for_incident(runbook: &str, incident: &str) -> RunbookStartRequest {
    RunbookStartRequest {
        incident_id: Some(incident.to_string()),
        ..start_of(runbook)
    }
}

/// [`start_of`], for the alert `alert`.
fn for_alert(runbook: &str, alert: &str) -> RunbookStartRequest {
    RunbookStartRequest {
        alert_id: Some(alert.to_string()),
        ..start_of(runbook)
    }
}

/// How many runs of runbooks there are.
async fn runs(server: &TestServer) -> TestResult<i64> {
    Ok(
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "RunbookExecution""#)
            .fetch_one(&server.pool)
            .await?,
    )
}

/// Starts `request` as `run`, which has to go well.
async fn started(
    backend: &PgWorkflowRunbookBackend,
    request: RunbookStartRequest,
    run: &RunPrincipal,
) -> TestResult {
    let result = backend.start_runbook(request, run).await?;
    if result.started {
        return Ok(());
    }
    Err(format!("the runbook was not started: {result:?}").into())
}

/// Why `run` may not start `request`.
async fn refused(
    backend: &PgWorkflowRunbookBackend,
    request: RunbookStartRequest,
    run: &RunPrincipal,
) -> TestResult<String> {
    match backend.start_runbook(request, run).await {
        Err(WorkflowError::NotAuthorized(why) | WorkflowError::StepRefused(why)) => Ok(why),
        other => Err(format!("the start was not refused: {other:?}").into()),
    }
}

fn allow(permissions: &[&str]) -> Vec<UserPermission> {
    permissions
        .iter()
        .map(|permission| UserPermission::allow(*permission))
        .collect()
}

/// A workflow starts the runbooks that what it runs as may start: a project admin, by default, and
/// the project owner start all of them, and a custom role those that its permissions reach.
#[tokio::test]
async fn a_workflow_starts_the_runbooks_that_what_it_runs_as_may_start() -> TestResult {
    let Some(server) = seeded_server().await? else {
        return Ok(());
    };
    seed_runbooks(&server).await?;
    let backend = backend(&server);
    for run in [run_by_default(), run_as_the_owner()] {
        started(&backend, start_of(REFUNDS), &run).await?;
        started(&backend, for_incident(INDEX, INCIDENT), &run).await?;
        started(&backend, for_alert(INDEX, ALERT), &run).await?;
    }
    assert_eq!(runs(&server).await?, 6);

    let readers = run_as_a_role(allow(&["ReadRunbook", "ReadAlert", "ReadIncident"]));
    for request in [start_of(REFUNDS), for_alert(REFUNDS, ALERT)] {
        assert_eq!(refused(&backend, request, &readers).await?, MAY_NOT_RUN);
    }

    // Permission to run the runbooks with a label is none to run the others.
    let payments = run_as_a_role(vec![UserPermission {
        label_ids: vec![PAYMENTS.to_string()],
        scope: Some(PermissionScope::Labels),
        ..UserPermission::allow("RunbookMember")
    }]);
    let not_theirs = refused(&backend, start_of(INDEX), &payments).await?;
    assert_eq!(not_theirs, MAY_NOT_RUN);
    assert_eq!(runs(&server).await?, 6, "nothing more is started");
    started(&backend, start_of(REFUNDS), &payments).await?;

    // A runbook is run for the incidents and alerts that the role reads.
    let runners = run_as_a_role(allow(&["CreateRunbookExecution", "ReadAlert"]));
    let unread = refused(&backend, for_incident(REFUNDS, INCIDENT), &runners).await?;
    assert!(
        unread.starts_with("You do not have permission to read incidents"),
        "{unread}"
    );
    assert_eq!(runs(&server).await?, 7);
    started(&backend, for_alert(REFUNDS, ALERT), &runners).await?;
    assert_eq!(runs(&server).await?, 8);
    Ok(())
}

/// A run whose role was not checked, and one of another project, start no runbook.
#[tokio::test]
async fn a_run_that_acts_as_nobody_known_starts_no_runbook() -> TestResult {
    let Some(server) = seeded_server().await? else {
        return Ok(());
    };
    seed_runbooks(&server).await?;
    let backend = backend(&server);
    let unchecked = RunPrincipal {
        grant: None,
        ..run_as_a_role(Vec::new())
    };
    assert_eq!(
        refused(&backend, start_of(REFUNDS), &unchecked).await?,
        "This workflow runs as the custom role Reporter, and who gave it those permissions was not checked when this run started, so this step can't act with them."
    );
    let elsewhere = run_in(Uuid::new_v4());
    assert_eq!(
        refused(&backend, start_of(REFUNDS), &elsewhere).await?,
        "This step is not of a run of this project, so OneUptime cannot tell what it may do here."
    );
    assert_eq!(runs(&server).await?, 0);
    Ok(())
}

/// No workflow finds a private incident or alert, whatever it runs as: a runbook for one is
/// answered exactly as one for a record that is not there, and is not started.
#[tokio::test]
async fn a_private_record_is_not_there_for_a_workflows_runbook() -> TestResult {
    let Some(server) = seeded_server().await? else {
        return Ok(());
    };
    seed_runbooks(&server).await?;
    run_sql(
        &server.pool,
        r#"UPDATE "Incident" SET "isPrivate" = TRUE; UPDATE "Alert" SET "isPrivate" = TRUE;"#,
    )
    .await?;
    let backend = backend(&server);
    let unknown = Uuid::new_v4().to_string();
    for run in [run_by_default(), run_as_the_owner()] {
        for (private, not_there, said) in [
            (
                for_incident(REFUNDS, INCIDENT),
                for_incident(REFUNDS, &unknown),
                "There is no such incident in this project.",
            ),
            (
                for_alert(REFUNDS, ALERT),
                for_alert(REFUNDS, &unknown),
                "There is no such alert in this project.",
            ),
        ] {
            let answer = backend.start_runbook(not_there, &run).await?;
            assert!(!answer.started, "{answer:?}");
            assert_eq!(answer.error.as_deref(), Some(said));
            assert_eq!(backend.start_runbook(private, &run).await?, answer);
        }
    }
    assert_eq!(runs(&server).await?, 0, "nothing is written");
    Ok(())
}
