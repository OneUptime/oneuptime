use std::sync::Arc;

use async_trait::async_trait;
use axum::response::IntoResponse as _;
use chrono::Utc;
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::workspace_messaging::WorkspaceMessaging;
use ou_db_pg::{DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_model_hooks::record_entries::RecordFeeds;
use ou_model_hooks::DashboardUrl;
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::auto_remediation::approval::{Approver, Person};
use crate::auto_remediation::decision_entries::describe_where;
use crate::code_webhooks::ProductNameSource;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Fixes with the fingerprint that the Dashboard makes of each in the browser, by the function
/// that the last Node server shared with it.
const FINGERPRINTS_IN_THE_BROWSER: &str =
    include_str!("../tests/fixtures/node_fix_fingerprints.json");

#[test]
fn a_fix_has_the_fingerprint_that_the_dashboard_sends_with_an_approval() -> TestResult {
    let table: serde_json::Value = serde_json::from_str(FINGERPRINTS_IN_THE_BROWSER)?;
    let fixes = table["fixes"].as_array().ok_or("no fixes")?;
    assert!(fixes.len() > 10);
    for fix in fixes {
        let (shown, sent) = (&fix[0], &fix[1]);
        let ours = compute_remediation_plan_fingerprint(
            shown["suggestionType"].as_str().unwrap_or_default(),
            shown["runbookId"].as_str(),
            shown.get("commandPlan"),
            shown.get("mcpToolCallPlan"),
        );
        assert_eq!(*sent, json!(ours), "{shown}");
    }
    Ok(())
}

#[test]
fn pure_remediation_fingerprint_risk_approval_step_and_error_mapping() {
    assert!(is_valid_plan_fingerprint("0123456789abcdef"));
    assert!(!is_valid_plan_fingerprint("0123456789ABCDEF"));
    assert!(!is_valid_plan_fingerprint("short"));

    let fp_rb = compute_remediation_plan_fingerprint("Runbook", Some("ABC"), None, None);
    assert!(is_valid_plan_fingerprint(&fp_rb));

    // command_plan_is_risky fallback branches
    assert!(!command_plan_is_risky(None));
    assert!(command_plan_is_risky(Some(&json!({"tier": "RiskyWrite"}))));
    assert!(command_plan_is_risky(Some(&json!({
        "commands": [{"command": "kubectl drain node-1"}]
    }))));
    assert!(command_plan_is_risky(Some(&json!({
        "commands": [{"kubectlTier": "RiskyWrite", "command": "kubectl apply -f x.yaml"}]
    }))));
    assert!(!command_plan_is_risky(Some(&json!({
        "commands": [{"command": "kubectl scale deploy/web --replicas=3"}]
    }))));

    // determine_approvals_needed & compute_approval_step
    assert_eq!(determine_approvals_needed(false, "McpToolCalls", None), 1);
    assert_eq!(determine_approvals_needed(true, "McpToolCalls", None), 2);
    assert_eq!(determine_approvals_needed(true, "Runbook", None), 1);
    assert_eq!(
        determine_approvals_needed(true, "CommandPlan", Some(&json!({"tier": "RiskyWrite"}))),
        2
    );

    assert_eq!(compute_approval_step(1, &fp_rb, None, None), "only");
    assert_eq!(compute_approval_step(2, &fp_rb, None, None), "first");
    assert_eq!(
        compute_approval_step(2, &fp_rb, Some("User-1"), Some(&fp_rb)),
        "second:user-1"
    );
    assert_eq!(
        compute_approval_step(2, &fp_rb, Some("User-1"), Some("0000000000000000")),
        "first"
    );

    // describe_where
    assert_eq!(describe_where(Some("Slack")), " from Slack");
    assert_eq!(
        describe_where(Some("MicrosoftTeams")),
        " from Microsoft Teams"
    );
    assert_eq!(describe_where(Some("Mattermost")), " from Mattermost");
    assert_eq!(describe_where(Some("Dashboard")), "");

    // refusal_of_plan
    assert!(refusal_of_plan(None).is_some());
    assert!(refusal_of_plan(Some(&json!({
        "commands": [{
            "sequence": 1,
            "stepType": "Kubectl",
            "runnerId": Uuid::new_v4().to_string(),
            "runnerNameSnapshot": "r1",
            "kubernetesClusterId": Uuid::new_v4().to_string(),
            "command": "kubectl delete namespace kube-system",
            "timeoutInMs": 30000,
            "rationale": "bad",
            "expectedEffect": "bad",
            "policyVerdict": "RequiresApproval"
        }]
    })))
    .is_some());
    // Nor is a shell command that its Runner would refuse, or one with such a rollback.
    for (command, rollback, of) in [
        ("rm -rf /srv/app", None, "Command 3"),
        ("uptime", Some("rm -rf /srv/app"), "Command 3's rollback"),
    ] {
        let plan = json!({
            "commands": [{
                "sequence": 3,
                "stepType": "Bash",
                "runnerId": Uuid::new_v4().to_string(),
                "command": command,
                "rollbackCommand": rollback,
                "policyVerdict": "RequiresApproval"
            }]
        });
        assert_eq!(
            refusal_of_plan(Some(&plan)),
            Some(format!("{of} cannot run: recursive or forced file deletion. Nothing ran. Dismiss the suggestion and let a new plan be composed."))
        );
    }
    // An evacuation is approved only by somebody who is told what it touches.
    let instance = Uuid::new_v4();
    let mut plan = json!({
        "commands": [{
            "sequence": 2,
            "stepType": "ResourceCommand",
            "runnerId": Uuid::new_v4().to_string(),
            "resourceType": "OpenStackCloud",
            "resourceId": Uuid::new_v4().to_string(),
            "resourceNameSnapshot": "prod",
            "command": format!("openstack server evacuate {instance}"),
            "policyVerdict": "RequiresApproval"
        }]
    });
    assert_eq!(
        refusal_of_plan(Some(&plan)).as_deref(),
        Some("Command 2 evacuates instances of OpenStack cloud \"prod\", and this plan does not say which, or whose they are. Nothing ran. Dismiss the suggestion and let a new plan be composed.")
    );
    plan["commands"][0]["reach"] = json!({ "route": "server evacuate", "kind": "changes" });
    assert_eq!(refusal_of_plan(Some(&plan)), None);
    plan["commands"][0]["reach"] = json!(null);
    plan["commands"][0]["command"] = json!(format!("openstack server reboot --soft {instance}"));
    assert_eq!(refusal_of_plan(Some(&plan)), None);

    // refused status mapping
    assert_eq!(
        refused(DbError::BadData("x".into())).0,
        http::StatusCode::BAD_REQUEST
    );
    assert_eq!(
        refused(DbError::NotFound("x".into())).0,
        http::StatusCode::NOT_FOUND
    );
    assert_eq!(
        refused(DbError::NotAuthorized("x".into())).0,
        http::StatusCode::UNPROCESSABLE_ENTITY
    );
    // A route answers an approval's refusal with the status the refusal has.
    for (error, status) in [
        (DbError::BadData("x".into()), 400),
        (DbError::Forbidden("x".into()), 403),
        (DbError::NotFound("x".into()), 404),
        (DbError::SsoRequired("x".into()), 406),
        (DbError::Conflict("x".into()), 409),
        (DbError::NotAuthorized("x".into()), 422),
    ] {
        let told = approval_error(refused(error)).into_response();
        assert_eq!(told.status().as_u16(), status);
    }
}

#[tokio::test]
async fn approve_and_execute_suggestion_pg_and_feed_helpers_cover_all_branches() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );

    let project_id = Uuid::new_v4();
    let user1 = Uuid::new_v4();
    let user2 = Uuid::new_v4();
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    let alert_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let alert_id = Uuid::new_v4();

    for uid in [user1, user2] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, $2, 'User', $3)"#,
        )
        .bind(uid)
        .bind(format!("rem-{}@example.com", uid.simple()))
        .bind(format!("rem-{}", uid.simple()))
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi", "requireTwoApprovalsForRiskierFixes")
           VALUES ($1, 1, 'RemProj', $2, TRUE, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("rem-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Created', 'created', '#ff0000', 1, TRUE)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber")
           VALUES ($1, 1, $2, 'Crash', 'crash-inc', $3, $4, 1)"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(inc_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Triggered', '#ff0000', 1, TRUE)"#,
    )
    .bind(alert_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'High', 'high', '#ff0000', 1)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "alertNumber")
           VALUES ($1, 1, $2, 'Latency', $3, $4, 1)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev)
    .execute(&pool)
    .await?;

    // Feed helper: neither incident nor alert -> false; alert -> true; incident -> true
    let feeds = RecordFeeds::new(
        DashboardUrl::default(),
        Arc::new(RecordedChannels::default()),
    );
    let _ = install_record_feeds(feeds.clone());
    let _ = installed_record_feeds();
    let now = Utc::now();
    assert!(
        !post_remediation_feed_with_feeds(&pool, &feeds, project_id, None, None, None, "x", now)
            .await
    );
    assert!(
        post_remediation_feed_with_feeds(
            &pool,
            &feeds,
            project_id,
            None,
            Some(alert_id),
            None,
            "Alert remediation note",
            now
        )
        .await
    );
    assert!(
        post_remediation_feed_with_feeds(
            &pool,
            &feeds,
            project_id,
            Some(incident_id),
            None,
            None,
            "Incident remediation note",
            now
        )
        .await
    );

    // start_runbook_execution_in_pg on missing runbook -> Err
    assert!(start_runbook_execution_in_pg(
        (&pool, None),
        project_id,
        Uuid::new_v4(),
        Some(incident_id),
        None,
        "AutoRemediation",
        Some(user1),
    )
    .await
    .is_err());

    let mut root_user1 = InteractionProps::root();
    root_user1.user_id = Some(user1.to_string());
    let mut root_user2 = InteractionProps::root();
    root_user2.user_id = Some(user2.to_string());
    let approver1 = Approver::Person(Person {
        service: &service,
        props: &root_user1,
    });
    let approver2 = Approver::Person(Person {
        service: &service,
        props: &root_user2,
    });
    let approver_anon = Approver::NotSignedIn(None);

    // 1. Not found
    let err = approve_and_execute_suggestion_pg(
        &pool,
        &RecordFeeds::default(),
        project_id,
        Uuid::new_v4(),
        approver1,
        None,
        None,
        "Dashboard",
    )
    .await
    .err()
    .ok_or("expected 404")?;
    assert_eq!(err.0, http::StatusCode::NOT_FOUND);

    // 2. Runbook with no runbookId -> 400; with missing runbookId -> runbook start fails & gives approval back!
    let sug_no_rb = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "incidentId", "status", "executionMode", "suggestionType")
           VALUES ($1, 1, $2, $3, 'Suggested', 'Suggest', 'Runbook')"#,
    )
    .bind(sug_no_rb)
    .bind(project_id)
    .bind(incident_id)
    .execute(&pool)
    .await?;
    let err = approve_and_execute_suggestion_pg(
        &pool,
        &RecordFeeds::default(),
        project_id,
        sug_no_rb,
        approver1,
        None,
        None,
        "Dashboard",
    )
    .await
    .err()
    .ok_or("expected missing runbook error")?;
    assert_eq!(err.0, http::StatusCode::BAD_REQUEST);

    // Insert a disabled Runbook so FK succeeds but start_runbook refuses -> approval given back so status stays Suggested!
    let disabled_rb = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runbook" ("_id", "version", "projectId", "name", "slug", "isEnabled", "steps")
           VALUES ($1, 1, $2, 'Disabled RB', 'disabled-rb', FALSE, '[]'::jsonb)"#,
    )
    .bind(disabled_rb)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "AutoRemediationSuggestion" SET "runbookId" = $1 WHERE "_id" = $2"#)
        .bind(disabled_rb)
        .bind(sug_no_rb)
        .execute(&pool)
        .await?;
    let err = approve_and_execute_suggestion_pg(
        &pool,
        &RecordFeeds::default(),
        project_id,
        sug_no_rb,
        approver1,
        None,
        None,
        "Dashboard",
    )
    .await
    .err()
    .ok_or("expected runbook start failure")?;
    assert_eq!(err.0, http::StatusCode::BAD_REQUEST);
    let status_after: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#)
            .bind(sug_no_rb)
            .fetch_one(&pool)
            .await?;
    assert_eq!(status_after, "Suggested");

    // 3. Wrong status -> 400
    sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion" SET "status" = 'Dismissed' WHERE "_id" = $1"#,
    )
    .bind(sug_no_rb)
    .execute(&pool)
    .await?;
    let err = approve_and_execute_suggestion_pg(
        &pool,
        &RecordFeeds::default(),
        project_id,
        sug_no_rb,
        approver1,
        None,
        None,
        "Dashboard",
    )
    .await
    .err()
    .ok_or("expected wrong status")?;
    assert_eq!(err.0, http::StatusCode::BAD_REQUEST);

    // 4. McpToolCalls: empty -> 400; disabled server -> 400; enabled server -> 2-person approval flow
    let mcp_server = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ExternalMcpServer" ("_id", "version", "projectId", "name", "url", "authType", "isEnabled")
           VALUES ($1, 1, $2, 'ops-mcp', 'https://mcp.example.com', 'None', FALSE)"#,
    )
    .bind(mcp_server)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let sug_mcp = Uuid::new_v4();
    let mcp_plan = json!({
        "calls": [{
            "sequence": 1,
            "serverId": mcp_server.to_string(),
            "serverNameSnapshot": "ops-mcp",
            "toolName": "restart_api",
            "arguments": {},
            "status": "Proposed"
        }]
    });
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "alertId", "status", "executionMode", "suggestionType", "mcpToolCallPlan")
           VALUES ($1, 1, $2, $3, 'Suggested', 'Suggest', 'McpToolCalls', $4)"#,
    )
    .bind(sug_mcp)
    .bind(project_id)
    .bind(alert_id)
    .bind(&mcp_plan)
    .execute(&pool)
    .await?;

    // Disabled server refused
    let err = approve_and_execute_suggestion_pg(
        &pool,
        &RecordFeeds::default(),
        project_id,
        sug_mcp,
        approver1,
        None,
        None,
        "Slack",
    )
    .await
    .err()
    .ok_or("expected disabled server error")?;
    assert_eq!(err.0, http::StatusCode::BAD_REQUEST);
    assert!(err.1.contains("ops-mcp"));

    // Enable server
    sqlx::query(r#"UPDATE "ExternalMcpServer" SET "isEnabled" = TRUE WHERE "_id" = $1"#)
        .bind(mcp_server)
        .execute(&pool)
        .await?;

    // Expected step mismatch -> 409
    let err = approve_and_execute_suggestion_pg(
        &pool,
        &RecordFeeds::default(),
        project_id,
        sug_mcp,
        approver1,
        None,
        Some("only"),
        "Slack",
    )
    .await
    .err()
    .ok_or("expected step mismatch")?;
    assert_eq!(err.0, http::StatusCode::CONFLICT);

    // System approver (no user_id) cannot give 1st of 2 approvals -> 400
    let err = approve_and_execute_suggestion_pg(
        &pool,
        &RecordFeeds::default(),
        project_id,
        sug_mcp,
        approver_anon,
        None,
        Some("first"),
        "Slack",
    )
    .await
    .err()
    .ok_or("expected authenticated user required")?;
    assert_eq!(err.0, http::StatusCode::BAD_REQUEST);

    // User1 gives 1st approval
    let first = approve_and_execute_suggestion_pg(
        &pool,
        &RecordFeeds::default(),
        project_id,
        sug_mcp,
        approver1,
        None,
        Some("first"),
        "Slack",
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    assert!(first.is_waiting_for_second_approval);

    // User1 trying 2nd approval -> 400 ALREADY_APPROVED_FIRST_MESSAGE
    let err = approve_and_execute_suggestion_pg(
        &pool,
        &RecordFeeds::default(),
        project_id,
        sug_mcp,
        approver1,
        None,
        None,
        "Slack",
    )
    .await
    .err()
    .ok_or("expected same approver rejected")?;
    assert_eq!(err.0, http::StatusCode::BAD_REQUEST);
    assert_eq!(err.1, ALREADY_APPROVED_FIRST_MESSAGE);

    // System approver trying 2nd approval -> 400
    let err = approve_and_execute_suggestion_pg(
        &pool,
        &RecordFeeds::default(),
        project_id,
        sug_mcp,
        approver_anon,
        None,
        None,
        "Slack",
    )
    .await
    .err()
    .ok_or("expected auth required for 2nd")?;
    assert_eq!(err.0, http::StatusCode::BAD_REQUEST);

    // User2 gives 2nd approval -> Approved + worker job enqueued
    let second = approve_and_execute_suggestion_pg(
        &pool,
        &RecordFeeds::default(),
        project_id,
        sug_mcp,
        approver2,
        None,
        None,
        "Mattermost",
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    assert!(!second.is_waiting_for_second_approval);
    assert_eq!(second.status, "Approved");

    // 5. AI disabled project refuses approval -> 400
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = FALSE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let err = approve_and_execute_suggestion_pg(
        &pool,
        &RecordFeeds::default(),
        project_id,
        sug_no_rb,
        approver1,
        None,
        None,
        "Dashboard",
    )
    .await
    .err()
    .ok_or("expected AI disabled error")?;
    assert_eq!(err.0, http::StatusCode::BAD_REQUEST);

    Ok(())
}

#[derive(Debug)]
struct TestProductName(Option<String>);

#[async_trait]
impl ProductNameSource for TestProductName {
    async fn product_name(&self) -> Option<String> {
        self.0.clone()
    }
}

#[tokio::test]
async fn a_fix_is_spoken_of_by_the_installations_own_address_and_name() {
    assert_eq!(
        dashboard_url_from_str(Some("https://status.acme.example/dashboard/"))
            .as_ref()
            .map(DashboardUrl::as_str),
        Some("https://status.acme.example/dashboard")
    );
    assert_eq!(
        dashboard_url_from_str(Some("http://127.0.0.1:8080/"))
            .as_ref()
            .map(DashboardUrl::as_str),
        Some("http://127.0.0.1:8080/dashboard")
    );
    assert!(dashboard_url_from_str(None).is_none());
    assert!(dashboard_url_from_str(Some("   ")).is_none());
    assert!(dashboard_url_from_str(Some("ftp://example.com")).is_none());
    assert!(dashboard_url_from_str(Some("not-a-url")).is_none());

    let messaging: Arc<dyn WorkspaceMessaging> = Arc::new(RecordedChannels::default());
    let feeds =
        record_feeds_for_remediation(Some("https://ops.acme.example/dashboard"), Some(&messaging));
    assert_eq!(
        feeds.dashboard_url.as_str(),
        "https://ops.acme.example/dashboard"
    );

    let custom: Arc<dyn ProductNameSource> =
        Arc::new(TestProductName(Some("  Acme Ops  ".to_string())));
    assert_eq!(resolve_product_name(Some(&custom)).await, "Acme Ops");
    let blank: Arc<dyn ProductNameSource> = Arc::new(TestProductName(Some("   ".to_string())));
    assert_eq!(
        resolve_product_name(Some(&blank)).await,
        DEFAULT_PRODUCT_NAME
    );
    let absent: Arc<dyn ProductNameSource> = Arc::new(TestProductName(None));
    assert_eq!(
        resolve_product_name(Some(&absent)).await,
        DEFAULT_PRODUCT_NAME
    );
    assert_eq!(resolve_product_name(None).await, DEFAULT_PRODUCT_NAME);
}
