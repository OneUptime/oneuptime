//! A workflow's page, through the app's own database hooks: who may page whom about what, what is
//! written of it, and what the step is told (`OnCallPageService`).

use super::*;
use crate::test_server::TestServer;
use crate::workflow::test_support::{
    run_as_a_role, run_by_default, run_sql, seeded_server, TestResult, ADA, ALERT, CRITICAL,
    PROJECT, TEAM, WORKFLOW,
};
use chrono::{TimeZone, Utc};
use ou_db_pg::{PermissionScope, UserPermission};
use ou_domain_incidents::pg::PgOnCallStore;
use ou_domain_incidents::state::{
    DispatchedNotification, OnCallStore, RecordingNotificationDispatcher, SystemClock,
};
use ou_workflow::WorkflowRunAs;
use std::time::Duration;

const INCIDENT: &str = "99999999-9999-4999-8999-999999999991";
const PRIMARY: &str = "99999999-9999-4999-8999-999999999992";
const SECONDARY: &str = "99999999-9999-4999-8999-999999999993";
const ARCHIVED: &str = "99999999-9999-4999-8999-999999999994";
const EMPTY_TEAM: &str = "99999999-9999-4999-8999-999999999995";

/// The backend on `server`, paging through a dispatcher that writes each page's notification.
fn backend(
    server: &TestServer,
) -> (
    PgWorkflowOnCallPageBackend,
    Arc<RecordingNotificationDispatcher>,
) {
    let store: Arc<dyn OnCallStore> =
        Arc::new(PgOnCallStore::new(server.pool.clone(), "test-secret", None));
    let dispatcher = Arc::new(RecordingNotificationDispatcher::paging_through(Arc::clone(
        &store,
    )));
    let pager = EscalationEngine::new(store, dispatcher.clone(), Arc::new(SystemClock));
    (
        PgWorkflowOnCallPageBackend::new(
            server.pool.clone(),
            server.database.service(),
            Arc::new(pager),
        ),
        dispatcher,
    )
}

/// Incident #4, "API down", three policies - Primary, Secondary and one that is archived - and a
/// team nobody is in.
async fn seed_policies(server: &TestServer) -> TestResult {
    run_sql(
        &server.pool,
        &format!(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
               VALUES ('99999999-9999-4999-8999-999999999901', 1, '{PROJECT}', 'Open', 'open-1', '#dc2626', 1, true);
               INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ('99999999-9999-4999-8999-999999999902', 1, '{PROJECT}', 'Sev1', 'sev1-1', '#dc2626', 1);
               INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "incidentNumber", "currentIncidentStateId", "incidentSeverityId")
               VALUES ('{INCIDENT}', 1, '{PROJECT}', 'API down', 'api-down', 4, '99999999-9999-4999-8999-999999999901', '99999999-9999-4999-8999-999999999902');
               INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug", "isArchived")
               VALUES ('{PRIMARY}', 1, '{PROJECT}', 'Primary', 'primary-1', false),
                      ('{SECONDARY}', 1, '{PROJECT}', 'Secondary', 'secondary-1', false),
                      ('{ARCHIVED}', 1, '{PROJECT}', 'Old', 'old-1', true);
               INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version")
               VALUES ('{EMPTY_TEAM}', '{PROJECT}', 'Night shift', 'night-shift-1', 1);"#
        ),
    )
    .await
}

fn strings(texts: &[&str]) -> Vec<String> {
    texts.iter().map(|text| (*text).to_string()).collect()
}

/// A page of `kind` about the seeded alert.
fn page_of(kind: PageTargetKind, ids: &[&str]) -> OnCallPageRequest {
    OnCallPageRequest {
        project_id: PROJECT.to_string(),
        workflow_id: WORKFLOW.to_string(),
        target_kind: kind,
        target_ids: strings(ids),
        target_emails: Vec::new(),
        unreadable_targets: Vec::new(),
        about: OnCallPageAbout::Alert {
            alert_id: ALERT.to_string(),
        },
        page_as: OnCallPageAs::Responders,
    }
}

fn something_new(title: &str, severity: Option<&str>) -> OnCallPageAbout {
    OnCallPageAbout::NewAlert {
        title: title.to_string(),
        message: Some("  The queue is not moving.  ".to_string()),
        alert_severity: severity.map(str::to_string),
    }
}

async fn count(server: &TestServer, table: &str) -> TestResult<i64> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT COUNT(*) FROM "{table}""#
    )))
    .fetch_one(&server.pool)
    .await?)
}

/// Why `page` was refused.
fn refusal(page: Result<OnCallPageResult, WorkflowError>) -> TestResult<String> {
    match page {
        Ok(result) => Err(format!("the page was not refused: {result:?}").into()),
        Err(error) => Ok(error.to_string()),
    }
}

/// A workflow's Page Users step pages its person directly (#15893): a run of the workflow with no
/// policy, the person's line, and their page naming that line, handed to the dispatcher that
/// reaches them through their notification rules. The step tells later steps who was paged.
#[tokio::test]
async fn a_page_users_step_pages_its_person_through_a_run_with_its_line() -> TestResult {
    let Some(server) = seeded_server().await? else {
        return Ok(());
    };
    let (backend, dispatcher) = backend(&server);
    let result = backend
        .page_with_principal(
            OnCallPageRequest {
                // Named twice, by either of what they are known by: paged once.
                target_emails: strings(&["ADA@example.com", "bob@example.com"]),
                ..page_of(PageTargetKind::Users, &[ADA])
            },
            Some(&run_by_default()),
        )
        .await?;
    assert!(result.succeeded, "{result:?}");
    assert_eq!(
        result.summary,
        "Paged Ada Lovelace about Alert #8. No member of this project has the email bob@example.com."
    );
    let people: Vec<_> = result
        .paged_users
        .iter()
        .map(|person| {
            (
                person.user_id.as_str(),
                person.name.as_str(),
                person.email.as_deref(),
            )
        })
        .collect();
    assert_eq!(people, vec![(ADA, "Ada Lovelace", Some("ada@example.com"))]);
    assert_eq!(result.alert_id.as_deref(), Some(ALERT));
    assert_eq!((&result.incident_id, &result.error), (&None, &None));

    let (run_id, policy, status, message, event, workflow, workflow_name): (
        Uuid,
        Option<Uuid>,
        String,
        String,
        String,
        Option<Uuid>,
        Option<String>,
    ) = sqlx::query_as(
        r#"SELECT "_id", "onCallDutyPolicyId", "status", "statusMessage", "userNotificationEventType",
               "triggeredByWorkflowId", "triggeredByWorkflowName"
           FROM "OnCallDutyPolicyExecutionLog" WHERE "triggeredByAlertId" = $1::uuid"#,
    )
    .bind(ALERT)
    .fetch_one(&server.pool)
    .await?;
    assert_eq!(
        (policy, status.as_str(), message.as_str(), event.as_str()),
        (None, "Executing", "1 person was paged.", ALERT_CREATED)
    );
    assert_eq!(
        (workflow, workflow_name.as_deref()),
        (Some(Uuid::parse_str(WORKFLOW)?), Some("Page on-call"))
    );
    // Her page names her line, which says the page went out, and carries its notification.
    let (line_status, notifications): (String, i64) = sqlx::query_as(
        r#"SELECT t."status",
               (SELECT COUNT(*) FROM "UserOnCallLogTimeline" n WHERE n."userNotificationLogId" = u."_id")
           FROM "UserOnCallLog" u
           JOIN "OnCallDutyPolicyExecutionLogTimeline" t
             ON t."_id" = u."onCallDutyPolicyExecutionLogTimelineId"
           WHERE u."onCallDutyPolicyExecutionLogId" = $1 AND u."userId" = $2::uuid
             AND t."alertSentToUserId" = $2::uuid"#,
    )
    .bind(run_id)
    .bind(ADA)
    .fetch_one(&server.pool)
    .await?;
    assert_eq!(
        (line_status.as_str(), notifications),
        ("Notification Sent", 1)
    );
    assert_eq!(
        dispatcher.sent(),
        vec![DispatchedNotification {
            kind: "page".to_string(),
            project_id: PROJECT.to_string(),
            target_id: ADA.to_string(),
            message: format!("[{run_id}] Disk full"),
        }]
    );
    Ok(())
}

/// The policies a page names for a record that is there already are each started as the workflow:
/// the run says which workflow started it, which kind of record it is about, and whether it only
/// keeps people informed.
#[tokio::test]
async fn policies_are_started_for_a_record_as_the_workflow() -> TestResult {
    let Some(server) = seeded_server().await? else {
        return Ok(());
    };
    seed_policies(&server).await?;
    let (backend, _) = backend(&server);
    let result = backend
        .page_with_principal(
            OnCallPageRequest {
                about: OnCallPageAbout::Incident {
                    incident_id: INCIDENT.to_string(),
                },
                page_as: OnCallPageAs::Observers,
                ..page_of(
                    PageTargetKind::OnCallPolicies,
                    &[SECONDARY, PRIMARY, SECONDARY, ARCHIVED],
                )
            },
            Some(&run_by_default()),
        )
        .await?;
    assert_eq!(
        result.summary,
        "Started on-call policies Secondary and Primary as observers for Incident #4. On-call policy Old is archived, so it pages no one."
    );
    assert_eq!(
        result.started_policy_ids,
        strings(&[SECONDARY, PRIMARY]),
        "each once, in the order they are named"
    );
    assert_eq!(result.incident_id.as_deref(), Some(INCIDENT));

    let one = backend
        .page_with_principal(
            page_of(PageTargetKind::OnCallPolicies, &[PRIMARY]),
            Some(&run_by_default()),
        )
        .await?;
    assert_eq!(one.summary, "Started on-call policy Primary for Alert #8.");

    type Run = (
        Option<Uuid>,
        Option<Uuid>,
        String,
        bool,
        Option<Uuid>,
        Option<String>,
    );
    let runs: Vec<Run> = sqlx::query_as(
        r#"SELECT "triggeredByIncidentId", "triggeredByAlertId", "userNotificationEventType",
               "isObserverPage", "triggeredByWorkflowId", "triggeredByWorkflowName"
           FROM "OnCallDutyPolicyExecutionLog"
           WHERE "onCallDutyPolicyId" = $1::uuid ORDER BY "createdAt""#,
    )
    .bind(PRIMARY)
    .fetch_all(&server.pool)
    .await?;
    let workflow = Some(Uuid::parse_str(WORKFLOW)?);
    let name = Some("Page on-call".to_string());
    assert_eq!(
        runs,
        vec![
            (
                Some(Uuid::parse_str(INCIDENT)?),
                None,
                "Incident Created".to_string(),
                true,
                workflow,
                name.clone()
            ),
            (
                None,
                Some(Uuid::parse_str(ALERT)?),
                "Alert Created".to_string(),
                false,
                workflow,
                name
            ),
        ]
    );
    assert_eq!(count(&server, "OnCallDutyPolicyExecutionLog").await?, 3);
    Ok(())
}

/// Something new becomes an alert of the project's most severe severity that is not archived,
/// made as the workflow, which says where it came from and starts the policies it carries.
#[tokio::test]
async fn something_new_becomes_an_alert_that_starts_its_policies() -> TestResult {
    let Some(server) = seeded_server().await? else {
        return Ok(());
    };
    seed_policies(&server).await?;
    run_sql(
        &server.pool,
        &format!(
            r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "isArchived", "version")
               VALUES (gen_random_uuid(), '{PROJECT}', 'Retired', 'retired-1', '#000000', 0, true, 1),
                      (gen_random_uuid(), '{PROJECT}', 'Low', 'low-1', '#000000', 9, false, 1);"#
        ),
    )
    .await?;
    let (backend, _) = backend(&server);
    let result = backend
        .page_with_principal(
            OnCallPageRequest {
                about: something_new("  Queue stuck ", None),
                ..page_of(PageTargetKind::OnCallPolicies, &[PRIMARY, SECONDARY])
            },
            Some(&run_by_default()),
        )
        .await?;
    let alert = Uuid::parse_str(result.alert_id.as_deref().ok_or("no alert was made")?)?;
    let (title, description, severity, root_cause, number): (
        String,
        Option<String>,
        Uuid,
        Option<String>,
        i32,
    ) = sqlx::query_as(
        r#"SELECT "title", "description", "alertSeverityId", "rootCause", "alertNumber"
           FROM "Alert" WHERE "_id" = $1"#,
    )
    .bind(alert)
    .fetch_one(&server.pool)
    .await?;
    assert_eq!(
        (title.as_str(), description.as_deref(), severity),
        (
            "Queue stuck",
            Some("The queue is not moving."),
            Uuid::parse_str(CRITICAL)?
        )
    );
    assert_eq!(
        root_cause.as_deref(),
        Some("Created by workflow **Page on-call** to page people.")
    );
    assert_eq!(
        result.summary,
        format!("Started on-call policies Primary and Secondary for Alert #{number}.")
    );
    // The alert starts them, once it is there.
    let mut runs = 0;
    for _ in 0..50 {
        runs = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog"
               WHERE "triggeredByAlertId" = $1 AND "userNotificationEventType" = 'Alert Created'"#,
        )
        .bind(alert)
        .fetch_one(&server.pool)
        .await?;
        if runs == 2_i64 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(runs, 2);
    Ok(())
}

/// Whom a page names is looked up before anything is written: a page that can reach nobody, or
/// whose alert cannot be made, leaves nothing behind.
#[tokio::test]
async fn a_page_that_can_reach_nobody_leaves_no_alert_behind() -> TestResult {
    let Some(server) = seeded_server().await? else {
        return Ok(());
    };
    seed_policies(&server).await?;
    let (backend, _) = backend(&server);
    let unknown = Uuid::new_v4().to_string();
    let severity_elsewhere = Uuid::new_v4().to_string();
    let run = run_by_default();
    let new_alert = || something_new("Queue stuck", None);
    for (request, why) in [
        (
            OnCallPageRequest {
                about: new_alert(),
                ..page_of(PageTargetKind::OnCallPolicies, &[&unknown, ARCHIVED])
            },
            format!("Nobody was paged. No on-call policy has the ID {unknown}. On-call policy Old is archived, so it pages no one."),
        ),
        (
            OnCallPageRequest {
                about: new_alert(),
                target_emails: strings(&[" Bob@Example.com "]),
                ..page_of(PageTargetKind::Users, &[&unknown])
            },
            format!("Nobody was paged. No member of this project has the ID {unknown}. No member of this project has the email bob@example.com."),
        ),
        (
            OnCallPageRequest {
                about: new_alert(),
                ..page_of(PageTargetKind::Teams, &[&unknown])
            },
            format!("Nobody was paged. No team has the ID {unknown}."),
        ),
        (
            OnCallPageRequest {
                about: new_alert(),
                ..page_of(PageTargetKind::OnCallSchedules, &[&unknown])
            },
            format!("Nobody was paged. No on-call schedule has the ID {unknown}."),
        ),
        (
            OnCallPageRequest {
                about: something_new("Queue stuck", Some(&severity_elsewhere)),
                ..page_of(PageTargetKind::Users, &[ADA])
            },
            format!("Nobody was paged. No alert severity has the ID {severity_elsewhere}."),
        ),
        // A severity is named by its ID alone.
        (
            OnCallPageRequest {
                about: something_new("Queue stuck", Some("Critical")),
                ..page_of(PageTargetKind::Users, &[ADA])
            },
            "Nobody was paged. No alert severity has the ID Critical.".to_string(),
        ),
        (
            OnCallPageRequest {
                about: OnCallPageAbout::Incident {
                    incident_id: unknown.clone(),
                },
                ..page_of(PageTargetKind::Users, &[ADA])
            },
            format!("Nobody was paged. No incident has the ID {unknown}."),
        ),
        (
            OnCallPageRequest {
                about: OnCallPageAbout::Alert {
                    alert_id: "8".to_string(),
                },
                ..page_of(PageTargetKind::Users, &[ADA])
            },
            "Nobody was paged. No alert has the ID 8.".to_string(),
        ),
    ] {
        assert_eq!(
            refusal(backend.page_with_principal(request, Some(&run)).await)?,
            why
        );
    }
    run_sql(
        &server.pool,
        r#"UPDATE "AlertSeverity" SET "isArchived" = true"#,
    )
    .await?;
    assert_eq!(
        refusal(
            backend
                .page_with_principal(
                    OnCallPageRequest {
                        about: new_alert(),
                        ..page_of(PageTargetKind::Users, &[ADA])
                    },
                    Some(&run),
                )
                .await
        )?,
        "Nobody was paged. This project has no alert severities, and a page about something new is an alert. Add one in Project Settings."
    );
    assert_eq!(count(&server, "Alert").await?, 1, "only the seeded alert");
    assert_eq!(count(&server, "OnCallDutyPolicyExecutionLog").await?, 0);
    Ok(())
}

/// No workflow sees a private incident or alert, whatever it runs as: a page about one is told
/// that it is not there, exactly as one about an ID that is nobody's.
#[tokio::test]
async fn a_private_record_is_not_there_for_a_workflow() -> TestResult {
    let Some(server) = seeded_server().await? else {
        return Ok(());
    };
    seed_policies(&server).await?;
    run_sql(
        &server.pool,
        r#"UPDATE "Alert" SET "isPrivate" = true; UPDATE "Incident" SET "isPrivate" = true;"#,
    )
    .await?;
    let (backend, dispatcher) = backend(&server);
    let as_the_owner = RunPrincipal {
        run_as: WorkflowRunAs::ProjectOwner,
        grant: Some(ou_workflow::principal::RunAsGrant {
            run_as: ou_workflow::principal::RunAsKind::ProjectOwner,
            ..Default::default()
        }),
        ..run_by_default()
    };
    for run in [run_by_default(), as_the_owner] {
        assert_eq!(
            refusal(
                backend
                    .page_with_principal(page_of(PageTargetKind::Users, &[ADA]), Some(&run))
                    .await
            )?,
            format!("Nobody was paged. No alert has the ID {ALERT}.")
        );
        assert_eq!(
            refusal(
                backend
                    .page_with_principal(
                        OnCallPageRequest {
                            about: OnCallPageAbout::Incident {
                                incident_id: INCIDENT.to_string(),
                            },
                            ..page_of(PageTargetKind::OnCallPolicies, &[PRIMARY])
                        },
                        Some(&run),
                    )
                    .await
            )?,
            format!("Nobody was paged. No incident has the ID {INCIDENT}.")
        );
    }
    assert_eq!(dispatcher.sent(), Vec::new());
    assert_eq!(count(&server, "OnCallDutyPolicyExecutionLog").await?, 0);
    Ok(())
}

/// A run pages with what its workflow runs as and never more: a role that may not start an on-call
/// run pages nobody, one that may start some teams' policies, or that does not see the project's
/// policies, cannot page people by naming no policy, one that cannot read schedules cannot page
/// one, and one whose role was not checked, or that is of no run at all, does nothing.
#[tokio::test]
async fn a_run_pages_with_what_its_workflow_runs_as() -> TestResult {
    let Some(server) = seeded_server().await? else {
        return Ok(());
    };
    seed_policies(&server).await?;
    let (backend, dispatcher) = backend(&server);
    let allow = |permissions: &[&str]| -> Vec<UserPermission> {
        permissions
            .iter()
            .map(|permission| UserPermission::allow(*permission))
            .collect()
    };
    let page_ada = || page_of(PageTargetKind::Users, &[ADA]);

    let reader = run_as_a_role(allow(&["ReadAlert", "ReadProjectOnCallDutyPolicy"]));
    for request in [
        page_ada(),
        page_of(PageTargetKind::OnCallPolicies, &[PRIMARY]),
    ] {
        let page = backend.page_with_principal(request, Some(&reader)).await;
        assert!(
            matches!(page, Err(WorkflowError::NotAuthorized(_))),
            "{page:?}"
        );
        assert!(
            refusal(page)?.starts_with("You do not have permission to create"),
            "in the words of any create the role may not make"
        );
    }

    let some_teams_policies = run_as_a_role(
        ["CreateProjectOnCallDutyPolicyExecutionLog", "ReadAlert"]
            .into_iter()
            .map(|permission| UserPermission {
                label_ids: strings(&["99999999-9999-4999-8999-999999999911"]),
                scope: Some(PermissionScope::Labels),
                ..UserPermission::allow(permission)
            })
            .collect(),
    );
    let no_policies = run_as_a_role(allow(&[
        "CreateProjectOnCallDutyPolicyExecutionLog",
        "ReadAlert",
    ]));
    for role in [&some_teams_policies, &no_policies] {
        let page = backend.page_with_principal(page_ada(), Some(role)).await;
        assert!(
            matches!(page, Err(WorkflowError::NotAuthorized(_))),
            "{page:?}"
        );
        assert!(
            refusal(page)?.starts_with("Paging people, teams or on-call schedules directly takes access to every on-call policy of the project. "),
        );
    }

    let no_schedules = run_as_a_role(allow(&[
        "CreateProjectOnCallDutyPolicyExecutionLog",
        "ReadProjectOnCallDutyPolicy",
        "ReadAlert",
    ]));
    let schedule = Uuid::new_v4().to_string();
    let page = refusal(
        backend
            .page_with_principal(
                page_of(PageTargetKind::OnCallSchedules, &[&schedule]),
                Some(&no_schedules),
            )
            .await,
    )?;
    assert!(
        page.starts_with("You do not have permission to read on-call schedules"),
        "{page}"
    );

    let unchecked = RunPrincipal {
        grant: None,
        ..run_as_a_role(Vec::new())
    };
    assert_eq!(
        refusal(backend.page_with_principal(page_ada(), Some(&unchecked)).await)?,
        "This workflow runs as the custom role Reporter, and who gave it those permissions was not checked when this run started, so this step can't act with them."
    );
    let elsewhere = RunPrincipal {
        project_id: Uuid::new_v4().to_string(),
        ..run_by_default()
    };
    for page in [
        backend.page(page_ada()).await,
        backend.page_with_principal(page_ada(), None).await,
        backend
            .page_with_principal(page_ada(), Some(&elsewhere))
            .await,
    ] {
        assert_eq!(refusal(page)?, NOBODY_ASKS);
    }
    assert_eq!(dispatcher.sent(), Vec::new());
    assert_eq!(count(&server, "OnCallDutyPolicyExecutionLog").await?, 0);

    // The role that may do just this much does it.
    let page = backend
        .page_with_principal(page_ada(), Some(&no_schedules))
        .await?;
    assert_eq!(page.summary, "Paged Ada Lovelace about Alert #8.");
    Ok(())
}

/// A page nobody was reached with says so and why, and keeps the record it was about for later
/// steps; one that could not be written is the step's error, never a page that went out.
#[tokio::test]
async fn a_page_that_reaches_nobody_or_is_not_written_says_so() -> TestResult {
    let Some(server) = seeded_server().await? else {
        return Ok(());
    };
    seed_policies(&server).await?;
    let (backend, _) = backend(&server);
    let result = backend
        .page_with_principal(
            page_of(PageTargetKind::Teams, &[EMPTY_TEAM]),
            Some(&run_by_default()),
        )
        .await?;
    let said = "Nobody was paged about Alert #8. Team Night shift has no members.";
    assert!(!result.succeeded);
    assert_eq!(
        (result.summary.as_str(), result.error.as_deref()),
        (said, Some(said))
    );
    assert_eq!(result.alert_id.as_deref(), Some(ALERT));

    run_sql(
        &server.pool,
        r#"CREATE FUNCTION refuse_pages() RETURNS trigger AS $$
           BEGIN RAISE EXCEPTION 'pages are refused'; END $$ LANGUAGE plpgsql;
           CREATE TRIGGER refuse_pages BEFORE INSERT ON "UserOnCallLog"
           FOR EACH ROW EXECUTE FUNCTION refuse_pages();"#,
    )
    .await?;
    let refused = backend
        .page_with_principal(
            page_of(PageTargetKind::Teams, &[TEAM]),
            Some(&run_by_default()),
        )
        .await;
    assert!(
        matches!(refused, Err(WorkflowError::Internal(_))),
        "{refused:?}"
    );
    assert_eq!(refusal(refused)?, COULD_NOT_BE_SENT);
    let failed: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog" WHERE "status" = 'Error'"#,
    )
    .fetch_one(&server.pool)
    .await?;
    assert_eq!(failed, 1);
    Ok(())
}

/// `assertRequestIsWellFormed`, asked before anything is read.
#[test]
fn a_page_names_somebody_something_and_no_more_than_a_hundred() {
    let refused = |request: OnCallPageRequest| {
        assert_well_formed(&request)
            .err()
            .map(|error| error.to_string())
    };
    let id = Uuid::new_v4().to_string();
    let many: Vec<&str> = std::iter::repeat_n(id.as_str(), 101).collect();
    assert_eq!(
        refused(page_of(PageTargetKind::Users, &[])).as_deref(),
        Some("A page needs somebody to page: a person, a team, an on-call schedule or an on-call policy.")
    );
    assert_eq!(
        refused(page_of(PageTargetKind::Users, &many)).as_deref(),
        Some("A page names at most 100 people, teams, on-call schedules and on-call policies. This one names 101.")
    );
    assert_eq!(refused(page_of(PageTargetKind::Users, &many[1..])), None);
    let new = |title: &str, page_as| OnCallPageRequest {
        about: something_new(title, None),
        page_as,
        ..page_of(PageTargetKind::Users, &[ADA])
    };
    assert_eq!(
        refused(new("  ", OnCallPageAs::Responders)).as_deref(),
        Some("A page about something new needs a title: it is what the people paged are told.")
    );
    assert_eq!(
        refused(new("Queue stuck", OnCallPageAs::Observers)).as_deref(),
        Some("Observers are kept informed about an incident or an alert that is already there, while somebody else responds. To page about something new, page responders.")
    );
    assert_eq!(refused(new("Queue stuck", OnCallPageAs::Responders)), None);
}

/// What the step says of everybody, in Node's words (`describePagedPerson`, `nameOutcome`,
/// `getSummary`).
#[test]
fn a_summary_says_who_was_paged_through_what_and_who_was_not_and_why() {
    let person = |name: Option<&str>, email: Option<&str>| Person {
        id: Uuid::new_v4(),
        name: name.map(str::to_string),
        email: email.map(str::to_string),
    };
    let (ada, bob, nobody) = (
        person(Some("Ada"), Some("ada@example.com")),
        person(Some("  "), Some("bob@example.com")),
        person(None, None),
    );
    let (sre, rota) = (
        NamedTarget {
            id: Uuid::new_v4(),
            name: "SRE".to_string(),
        },
        NamedTarget {
            id: Uuid::new_v4(),
            name: "Primary rota".to_string(),
        },
    );
    let targets = ResolvedTargets {
        teams: vec![sre.clone()],
        schedules: vec![rota.clone()],
        ..ResolvedTargets::default()
    };
    let names = Names {
        people: [&ada, &bob, &nobody]
            .into_iter()
            .map(|person| (person.id, person.clone()))
            .collect(),
        targets: &targets,
    };
    let id = |id: Uuid| Some(id.to_string());
    let paged = |user: &Person, team, schedule, covering: Option<&Person>| DirectPagePaged {
        user_id: user.id.to_string(),
        covering_for_user_id: covering.map(|person| person.id.to_string()),
        team_id: team,
        schedule_id: schedule,
        already_paged_by_execution_log_id: None,
    };
    let described = [
        names.describe(&paged(&ada, None, None, None)),
        names.describe(&paged(&ada, id(sre.id), None, None)),
        names.describe(&paged(&bob, None, id(rota.id), Some(&ada))),
        names.describe(&paged(&nobody, None, None, Some(&bob))),
    ];
    assert_eq!(
        described,
        [
            "Ada",
            "Ada (member of SRE)",
            "bob@example.com (on call in Primary rota, covering for Ada)",
            "Someone (covering for bob@example.com)",
        ]
    );

    let skipped = |reason, user: Option<&Person>, target: Option<Uuid>, away_until| {
        names.why_not(&DirectPageNotPaged {
            reason,
            user_id: user.map(|person| person.id.to_string()),
            team_id: target.map(|id| id.to_string()),
            schedule_id: target.map(|id| id.to_string()),
            away_until,
        })
    };
    let friday = Utc.with_ymd_and_hms(2026, 12, 25, 9, 30, 0).single();
    for (said, expected) in [
        (
            skipped(DirectPageNotPagedReason::Away, Some(&ada), None, friday),
            "Ada was not paged: they are away until 2026-12-25 09:30 UTC, and nobody is named to cover for them.",
        ),
        (
            skipped(DirectPageNotPagedReason::Away, Some(&ada), None, None),
            "Ada was not paged: they are away, and nobody is named to cover for them.",
        ),
        (
            skipped(DirectPageNotPagedReason::NotAProjectMember, Some(&bob), None, None),
            "bob@example.com was not paged: they are not a member of this project.",
        ),
        (
            skipped(DirectPageNotPagedReason::NobodyOnCall, None, Some(rota.id), None),
            "Nobody is on call in schedule Primary rota right now.",
        ),
        (
            skipped(DirectPageNotPagedReason::EmptyTeam, None, Some(sre.id), None),
            "Team SRE has no members.",
        ),
        (
            skipped(DirectPageNotPagedReason::EmptyTeam, None, None, None),
            "Team (unnamed) has no members.",
        ),
        (
            skipped(DirectPageNotPagedReason::PageNotSent, Some(&ada), None, None),
            "Ada was not paged: none of their notification rules or methods could reach them.",
        ),
    ] {
        assert_eq!(said, expected);
    }

    let not_paged = strings(&["Team SRE has no members."]);
    assert_eq!(
        summary_of("Alert #8", &described[..2], &[&sre], &not_paged, true),
        "Paged Ada and Ada (member of SRE) as observers about Alert #8. Started on-call policy SRE as observers for Alert #8. Team SRE has no members."
    );
    assert_eq!(
        summary_of("Incident INC-4", &[], &[], &not_paged, false),
        "Nobody was paged about Incident INC-4. Team SRE has no members."
    );
    let letters = strings(&["A", "B", "C", "D", "E", "F", "G"]);
    for (count, joined) in [
        (0, ""),
        (1, "A"),
        (2, "A and B"),
        (3, "A, B and C"),
        (5, "A, B, C, D and E"),
        (6, "A, B, C, D, E and 1 other"),
        (7, "A, B, C, D, E and 2 others"),
    ] {
        assert_eq!(join_names(&letters[..count]), joined);
    }
    assert_eq!(as_sentence(" It is gone "), "It is gone.");
    assert_eq!(as_sentence("Is it?"), "Is it?");
}
