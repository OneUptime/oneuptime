//! OneUptime AI's tools that set something up - a monitor, a status page, an SLO, a workflow -
//! create their records through the app's own service, as Node's toolbox created them through
//! each model's service: every hook of a create runs (#15341). They take Node's arguments
//! (#15375): what each makes is checked through Ask AI in `ou-ai`'s tests.

use std::sync::Arc;

use crate::support::{composition, Services, TestResult};
use ou_ai::agentic::ObservabilityToolExecutor;
use ou_ai::toolbox::{PgClickHouseToolExecutor, ToolCallerContext, TOOL_CREATES_NOT_WIRED_MESSAGE};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{InteractionProps, UserPermission, UserTenantAccessPermission, UserType};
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
        allowed_label_ids: Vec::new(),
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
