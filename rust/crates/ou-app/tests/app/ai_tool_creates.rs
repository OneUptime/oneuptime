//! OneUptime AI's tools that set something up - a monitor, a status page, an SLO, a workflow -
//! create their records through the app's own service, as Node's toolbox created them through
//! each model's service: every hook of a create runs (#15341). They take Node's arguments
//! (#15375): what each makes is checked through Ask AI in `ou-ai`'s tests.

use std::sync::Arc;

use crate::support::{composition, Services, TestResult};
use ou_ai::agentic::ObservabilityToolExecutor;
use ou_ai::toolbox::{PgClickHouseToolExecutor, ToolCallerContext, TOOL_CREATES_NOT_WIRED_MESSAGE};
use ou_base_api::InMemoryAuthResolver;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{InteractionProps, UserPermission, UserTenantAccessPermission, UserType};
use ou_domain_incidents::ai_tool_reads::IncidentsAiToolReader;
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, ReferenceAiDraftProvider,
    ReferenceTranscriptProvider, SystemClock, UndeliveredNotificationDispatcher,
};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use uuid::Uuid;

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn caller(project_id: Uuid, user_id: Uuid, allow_mutations: bool) -> ToolCallerContext {
    ToolCallerContext {
        project_id,
        user_id: Some(user_id),
        ai_run_id: None,
        allow_mutations,
        shared_report_of: None,
    }
}

/// The id the tool's answer names after `before` and up to `after`: "(id: ...)".
fn id_in(text: &str, before: &str, after: char) -> TestResult<Uuid> {
    let start = text
        .find(before)
        .map(|at| at + before.len())
        .ok_or_else(|| format!("no {before:?} in {text}"))?;
    let id = text[start..].split(after).next().unwrap_or_default();
    Ok(Uuid::parse_str(id)?)
}

async fn count(pool: &PgPool, sql: &'static str, id: Uuid) -> TestResult<i64> {
    Ok(sqlx::query_scalar::<_, i64>(sql)
        .bind(id)
        .fetch_one(pool)
        .await?)
}

#[tokio::test]
async fn the_ai_setup_tools_create_through_the_service_so_every_create_hook_runs() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let composition = composition(&services, &[]).await?;
    let service = composition.database.service();
    let pool = composition.datastores.postgres.clone();

    // The person who makes the project, and so is a member of it.
    let owner = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, 'owner@ai-tools.test', $2, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(owner)
    .bind(format!("usr-{}", owner.simple()))
    .execute(&pool)
    .await?;
    let as_owner = InteractionProps {
        user_id: Some(owner.to_string()),
        ..InteractionProps::root()
    };
    let project = service
        .create(
            find_table("Project").ok_or("the Project table")?,
            object(json!({ "name": "AI Tools Co", "createdByUserId": owner.to_string() })),
            &as_owner,
            Vec::new(),
        )
        .await?
        .record;
    let project_id = Uuid::parse_str(
        &project
            .get("_id")
            .and_then(ou_db_pg::relation_id::read)
            .ok_or("the project's id")?,
    )?;
    let project_text = project_id.to_string();
    // The tools act for the person who asked, signed in to the project as its owner: never as
    // OneUptime itself.
    let mut as_person = InteractionProps::root();
    as_person.is_root = false;
    as_person.user_type = UserType::User;
    as_person.user_id = Some(owner.to_string());
    as_person.tenant_id = Some(project_text.clone());
    as_person.user_tenant_access_permission = HashMap::from([(
        project_text.clone(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    )]);
    let tools = PgClickHouseToolExecutor::new(pool.clone(), None, caller(project_id, owner, true))
        .with_record_writer(Arc::clone(&service), as_person.clone());
    let run = |tool: &'static str, args: Value| {
        let tools = tools.clone();
        let project_text = project_text.clone();
        async move {
            tools
                .execute_observability_tool(&project_text, tool, &object(args))
                .await
        }
    };

    // A monitor: the project's operational status stamped by its create hook, which the
    // tool's own insert left out of a NOT NULL column.
    let outcome = run(
        "set_up_monitor",
        json!({ "name": "Checkout DB", "kind": "port", "address": "db.internal", "port": 5432 }),
    )
    .await?;
    assert!(outcome.success, "{outcome:?}");
    let monitor = id_in(&outcome.text, "(id: ", ')')?;
    let row = sqlx::query(
        r#"SELECT m."name", m."monitorType", m."slug", m."createdByUserId", s."isOperationalState"
             FROM "Monitor" m JOIN "MonitorStatus" s ON s."_id" = m."currentMonitorStatusId"
            WHERE m."_id" = $1"#,
    )
    .bind(monitor)
    .fetch_one(&pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("name")?, "Checkout DB");
    assert_eq!(row.try_get::<String, _>("monitorType")?, "Port");
    assert!(!row.try_get::<String, _>("slug")?.is_empty());
    assert_eq!(
        row.try_get::<Option<Uuid>, _>("createdByUserId")?,
        Some(owner)
    );
    assert_eq!(
        row.try_get::<Option<bool>, _>("isOperationalState")?,
        Some(true)
    );

    // An SLO: its create success seeds the three recommended burn rate rules.
    let outcome = run(
        "set_up_slo",
        json!({
            "name": "Checkout availability",
            "sliType": "monitor_uptime",
            "targetPercentage": 99.5,
            "monitors": ["Checkout DB"]
        }),
    )
    .await?;
    assert!(outcome.success, "{outcome:?}");
    let slo = id_in(&outcome.text, "(id: ", ')')?;
    assert_eq!(
        count(
            &pool,
            r#"SELECT COUNT(*) FROM "ServiceLevelObjectiveBurnRateRule"
                WHERE "serviceLevelObjectiveId" = $1 AND "deletedAt" IS NULL"#,
            slo,
        )
        .await?,
        3
    );

    // A status page: its create hook fills the theme and visual theme a new page starts with.
    let outcome = run(
        "publish_status_page",
        json!({ "name": "Checkout status", "monitors": ["Checkout DB"] }),
    )
    .await?;
    assert!(outcome.success, "{outcome:?}");
    let row = sqlx::query(
        r#"SELECT "theme", "visualTheme", "createdByUserId" FROM "StatusPage"
            WHERE "projectId" = $1 AND "name" = 'Checkout status'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        row.try_get::<Option<String>, _>("theme")?.as_deref(),
        Some("System")
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("visualTheme")?.as_deref(),
        Some("Modern")
    );
    assert_eq!(
        row.try_get::<Option<Uuid>, _>("createdByUserId")?,
        Some(owner)
    );

    // A workflow, from its draft: made off, for a person to look at before it runs, its
    // trigger denormalized by its create hook.
    let outcome = run(
        "create_workflow",
        json!({
            "name": "Page on checkout errors",
            "steps": [
                { "id": "start", "componentId": "manual" },
                { "id": "note", "componentId": "log", "arguments": { "value": "checkout" } }
            ],
            "connections": [{ "from": "start", "to": "note" }]
        }),
    )
    .await?;
    assert!(outcome.success, "{outcome:?}");
    let workflow = id_in(&outcome.text, "Its id is ", '.')?;
    let row = sqlx::query(
        r#"SELECT "isEnabled", "slug", "triggerId", "createdByUserId" FROM "Workflow" WHERE "_id" = $1"#,
    )
    .bind(workflow)
    .fetch_one(&pool)
    .await?;
    assert_eq!(row.try_get::<Option<bool>, _>("isEnabled")?, Some(false));
    assert!(!row.try_get::<String, _>("slug")?.is_empty());
    assert_eq!(
        row.try_get::<Option<String>, _>("triggerId")?.as_deref(),
        Some("manual")
    );
    assert_eq!(
        row.try_get::<Option<Uuid>, _>("createdByUserId")?,
        Some(owner)
    );
    // A draft that cannot be saved makes nothing.
    let refused = run(
        "create_workflow",
        json!({ "name": "No trigger", "steps": [], "connections": [] }),
    )
    .await?;
    assert!(!refused.success, "{refused:?}");
    assert!(
        refused.text.contains("Nothing was saved."),
        "{}",
        refused.text
    );

    // Without mutations allowed, nothing is made; without a service to create through, the
    // tool says so.
    let read_only =
        PgClickHouseToolExecutor::new(pool.clone(), None, caller(project_id, owner, false))
            .with_record_writer(Arc::clone(&service), as_person.clone());
    let refused = read_only
        .execute_observability_tool(
            &project_text,
            "set_up_slo",
            &object(json!({ "name": "Nope" })),
        )
        .await;
    assert!(
        refused.is_err() || refused.as_ref().is_ok_and(|outcome| !outcome.success),
        "{refused:?}"
    );
    let unwired =
        PgClickHouseToolExecutor::new(pool.clone(), None, caller(project_id, owner, true));
    let said = unwired
        .execute_observability_tool(
            &project_text,
            "set_up_slo",
            &object(json!({ "name": "Nope" })),
        )
        .await;
    let text = match said {
        Ok(outcome) => outcome.error_message.unwrap_or(outcome.text),
        Err(error) => error,
    };
    assert!(text.contains(TOOL_CREATES_NOT_WIRED_MESSAGE), "{text}");
    assert_eq!(
        count(
            &pool,
            r#"SELECT COUNT(*) FROM "ServiceLevelObjective" WHERE "projectId" = $1 AND "name" = 'Nope'"#,
            project_id,
        )
        .await?,
        0
    );
    Ok(())
}

#[tokio::test]
async fn the_remaining_setup_actions_run_end_to_end_with_all_domain_hooks() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let composition = composition(&services, &[]).await?;
    let service = composition.database.service();
    let pool = composition.datastores.postgres.clone();

    let owner = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, 'owner2@ai-tools.test', $2, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(owner)
    .bind(format!("usr-{}", owner.simple()))
    .execute(&pool)
    .await?;
    let as_owner = InteractionProps {
        user_id: Some(owner.to_string()),
        ..InteractionProps::root()
    };
    let project = service
        .create(
            find_table("Project").ok_or("the Project table")?,
            object(json!({ "name": "Setup Parity Co", "createdByUserId": owner.to_string() })),
            &as_owner,
            Vec::new(),
        )
        .await?
        .record;
    let project_id = Uuid::parse_str(
        &project
            .get("_id")
            .and_then(ou_db_pg::relation_id::read)
            .ok_or("the project's id")?,
    )?;
    let project_text = project_id.to_string();

    let mut as_person = InteractionProps::root();
    as_person.is_root = false;
    as_person.user_type = UserType::User;
    as_person.user_id = Some(owner.to_string());
    as_person.tenant_id = Some(project_text.clone());
    as_person.user_tenant_access_permission = HashMap::from([(
        project_text.clone(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    )]);
    let incidents_state = IncidentsDomainState::new(
        Arc::new(InMemoryAuthResolver::new("ai-tool-creates-secret")),
        Arc::new(PgIncidentsStore::new(pool.clone())),
        Arc::new(PgOnCallStore::new(
            pool.clone(),
            "ai-tool-creates-secret",
            None,
        )),
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(UndeliveredNotificationDispatcher),
        "ai-tool-creates-secret",
        Arc::new(SystemClock),
        IncidentsSharedParts {
            cache: composition.datastores.cache_backend(),
            atomic_cache: composition.datastores.atomic_cache(),
            audit_log: composition.database.emitters().audit,
        },
    );
    incidents_state.set_record_service(Arc::clone(&service));
    let tools = PgClickHouseToolExecutor::new(pool.clone(), None, caller(project_id, owner, true))
        .with_record_writer(Arc::clone(&service), as_person.clone())
        .with_incidents_tool_reader(Arc::new(IncidentsAiToolReader::new(incidents_state)));
    let run = |tool: &'static str, args: Value| {
        let tools = tools.clone();
        let project_text = project_text.clone();
        async move {
            tools
                .execute_observability_tool(&project_text, tool, &object(args))
                .await
        }
    };

    // 1. invite_people: TeamMemberHooks creates placeholder User + pending TeamMember on Members.
    let outcome = run("invite_people", json!({ "emails": ["ana@ai-tools.test"] })).await?;
    assert!(outcome.success, "{outcome:?}");
    assert!(
        outcome.text.starts_with("Invited ana@ai-tools.test"),
        "{}",
        outcome.text
    );
    let membership = |email: &'static str| {
        sqlx::query_as::<_, (Uuid, bool)>(
            r#"SELECT u."_id", tm."hasAcceptedInvitation" FROM "User" u
                 JOIN "TeamMember" tm ON tm."userId" = u."_id"
                WHERE tm."projectId" = $1 AND u."email" = $2 AND tm."deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(email)
        .fetch_one(&pool)
    };
    let (ana_id, has_ana_joined) = membership("ana@ai-tools.test").await?;
    assert!(!has_ana_joined);
    // Where the server's master admin has it so, they join at once, and are said to (#14611).
    let add_without_invitation = |on: bool| {
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "version", "addTeamMembersWithoutInvitation")
               VALUES ($1, 1, $2)
               ON CONFLICT ("_id") DO UPDATE SET "addTeamMembersWithoutInvitation" = $2"#,
        )
        .bind(Uuid::nil())
        .bind(on)
        .execute(&pool)
    };
    add_without_invitation(true).await?;
    let outcome = run("invite_people", json!({ "emails": ["ben@ai-tools.test"] })).await?;
    assert!(outcome.success, "{outcome:?}");
    assert!(
        outcome.text.starts_with("Added ben@ai-tools.test"),
        "{}",
        outcome.text
    );
    assert!(membership("ben@ai-tools.test").await?.1);
    assert!(!membership("ana@ai-tools.test").await?.1);
    add_without_invitation(false).await?;

    // 2. set_up_paging: PolicyHooks creates Level 1 + catch-all incident/alert rules, and
    //    set_up_paging adds Level 2 for invited ana@ai-tools.test + sets repeatTimes.
    let outcome = run(
        "set_up_paging",
        json!({
            "includeMe": true,
            "escalateTo": ["ana@ai-tools.test"],
            "afterMinutes": 10,
            "repeatTimes": 2
        }),
    )
    .await?;
    assert!(outcome.success, "{outcome:?}");
    let policy_row = sqlx::query(
        r#"SELECT "_id", "name", "repeatPolicyIfNoOneAcknowledges", "repeatPolicyIfNoOneAcknowledgesNoOfTimes"
             FROM "OnCallDutyPolicy"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let policy_id: Uuid = policy_row.try_get("_id")?;
    let policy_name: String = policy_row.try_get("name")?;
    assert_eq!(
        policy_row.try_get::<Option<bool>, _>("repeatPolicyIfNoOneAcknowledges")?,
        Some(true)
    );
    assert_eq!(
        policy_row.try_get::<Option<i32>, _>("repeatPolicyIfNoOneAcknowledgesNoOfTimes")?,
        Some(2)
    );
    // Both escalation rules exist (Level 1 with owner + 10 min wait, Level 2 with ana).
    let level_count = count(
        &pool,
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyEscalationRule"
            WHERE "onCallDutyPolicyId" = $1 AND "deletedAt" IS NULL"#,
        policy_id,
    )
    .await?;
    assert_eq!(level_count, 2);
    let level2_ana: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyEscalationRuleUser" u
             JOIN "OnCallDutyPolicyEscalationRule" r ON r."_id" = u."onCallDutyPolicyEscalationRuleId"
            WHERE r."onCallDutyPolicyId" = $1 AND r."order" = 2 AND u."userId" = $2 AND u."deletedAt" IS NULL"#,
    )
    .bind(policy_id)
    .bind(ana_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(level2_ana, 1);
    // Both catch-all IncidentOnCallRule and AlertOnCallRule were created by PolicyHooks.
    assert_eq!(
        count(
            &pool,
            r#"SELECT COUNT(*) FROM "IncidentOnCallRuleOnCallDutyPolicy"
                WHERE "onCallDutyPolicyId" = $1"#,
            policy_id,
        )
        .await?,
        1
    );
    assert_eq!(
        count(
            &pool,
            r#"SELECT COUNT(*) FROM "AlertOnCallRuleOnCallDutyPolicy"
                WHERE "onCallDutyPolicyId" = $1"#,
            policy_id,
        )
        .await?,
        1
    );

    // 3. add_to_on_call_policy: adds a team to Level 1.
    let sre_team = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", version, "projectId", name, slug)
           VALUES ($1, 1, $2, 'SRE', $3)"#,
    )
    .bind(sre_team)
    .bind(project_id)
    .bind(format!("sre-{}", sre_team.simple()))
    .execute(&pool)
    .await?;
    let outcome = run(
        "add_to_on_call_policy",
        json!({ "policy": policy_name, "teams": ["SRE"] }),
    )
    .await?;
    assert!(outcome.success, "{outcome:?}");
    let team_links: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyEscalationRuleTeam" t
             JOIN "OnCallDutyPolicyEscalationRule" r ON r."_id" = t."onCallDutyPolicyEscalationRuleId"
            WHERE r."onCallDutyPolicyId" = $1 AND t."teamId" = $2 AND t."deletedAt" IS NULL"#,
    )
    .bind(policy_id)
    .bind(sre_team)
    .fetch_one(&pool)
    .await?;
    assert_eq!(team_links, 1);

    // 4. set_how_to_reach_me: saves verified email ladder for owner.
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", version, "projectId", "userId", email, "isVerified", "isAddedByAdmin", "verificationCode", "verificationFailedAttempts")
           VALUES ($1, 1, $2, $3, 'owner2@ai-tools.test', TRUE, FALSE, '000000', 0)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(owner)
    .execute(&pool)
    .await?;
    let outcome = run(
        "set_how_to_reach_me",
        json!({ "steps": [{ "by": "email", "afterMinutes": 0 }] }),
    )
    .await?;
    assert!(outcome.success, "{outcome:?}");
    assert!(
        count(
            &pool,
            r#"SELECT COUNT(*) FROM "UserNotificationRule"
                WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            project_id,
        )
        .await?
            >= 4
    );

    // 5. apply_setup_health_fix: enables SMS notifications on the project.
    sqlx::query(r#"UPDATE "Project" SET "enableSmsNotifications" = FALSE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let outcome = run(
        "apply_setup_health_fix",
        json!({ "fix": "turn_on_channel", "channel": "sms" }),
    )
    .await?;
    assert!(outcome.success, "{outcome:?}");
    let sms_enabled: bool =
        sqlx::query_scalar(r#"SELECT "enableSmsNotifications" FROM "Project" WHERE "_id" = $1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    assert!(sms_enabled);

    // 6. Create monitor + status page, then add_monitors_to_status_page, then who_is_told.
    let outcome = run(
        "set_up_website_monitoring",
        json!({ "address": "https://checkout.ai-tools.test" }),
    )
    .await?;
    assert!(outcome.success, "{outcome:?}");
    let page_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", version, "projectId", name, slug)
           VALUES ($1, 1, $2, 'Public Status', $3)"#,
    )
    .bind(page_id)
    .bind(project_id)
    .bind(format!("public-status-{}", page_id.simple()))
    .execute(&pool)
    .await?;
    let outcome = run(
        "add_monitors_to_status_page",
        json!({
            "statusPage": "Public Status",
            "monitors": ["checkout.ai-tools.test"]
        }),
    )
    .await?;
    assert!(outcome.success, "{outcome:?}");
    assert_eq!(
        count(
            &pool,
            r#"SELECT COUNT(*) FROM "StatusPageResource"
                WHERE "statusPageId" = $1 AND "deletedAt" IS NULL"#,
            page_id,
        )
        .await?,
        1
    );

    // 7. who_is_told runs through the real ou-domain-incidents reader installed by composition!
    let outcome = run(
        "who_is_told",
        json!({ "monitor": "checkout.ai-tools.test" }),
    )
    .await?;
    assert!(outcome.success, "{outcome:?}");
    assert!(
        outcome.text.contains(&policy_name),
        "who_is_told should trace to the newly created policy {policy_name:?}: {}",
        outcome.text
    );
    Ok(())
}
