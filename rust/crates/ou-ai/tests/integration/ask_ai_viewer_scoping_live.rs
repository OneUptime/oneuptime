//! Live PostgreSQL + ClickHouse integration tests for `#16114`:
//! 1. Non-admin `ProjectMember` and label-scoped readers can query incidents, alerts, monitors,
//!    timelines, and investigations via Ask AI / `PgClickHouseToolExecutor` (`PgService` RBAC +
//!    record privacy applied INSIDE SQL BEFORE `LIMIT` — eliminating LIMIT-before-RBAC starvation
//!    past index 20).
//! 2. `lookup_context` (`type: "attributeKeys"`) names the attributes of the telemetry that whoever
//!    asks may read, and those of a company's AI chats only to who may read them.

use chrono::{Duration as ChronoDuration, Utc};
use ou_ai::ask_ai::tools::offered_tool_names;
use ou_ai::hooks::register_model_hooks;
use ou_ai::toolbox::{
    ClickHouseQueryClient, HttpClickHouseQueryClient, PgClickHouseToolExecutor, ToolCallerContext,
};
use ou_ai::ObservabilityToolExecutor;
use ou_db_pg::server_products::ServerProductsSource;
use ou_db_pg::{
    InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission, UserType,
};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn args_map(val: Value) -> Map<String, Value> {
    val.as_object().cloned().unwrap_or_default()
}

fn user_props(
    project_id: Uuid,
    user_id: Uuid,
    permissions: Vec<UserPermission>,
) -> InteractionProps {
    InteractionProps {
        is_root: false,
        is_master_admin: false,
        user_type: UserType::User,
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        user_tenant_access_permission: HashMap::from([(
            project_id.to_string(),
            UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            },
        )]),
        ..InteractionProps::default()
    }
}

fn ch_time_str(ts: chrono::DateTime<Utc>) -> String {
    ts.format("%Y-%m-%d %H:%M:%S%.6f").to_string()
}

fn ch_date_str(ts: chrono::DateTime<Utc>) -> String {
    ts.format("%Y-%m-%d %H:%M:%S").to_string()
}

#[tokio::test]
async fn viewer_scoped_pg_reads_enforce_privacy_and_labels_before_limit_past_index_20() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    crate::shared_reads::install();
    // With the server's own rules of whose runs of OneUptime AI a person reads.
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks, &ServerProductsSource::default())?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ));

    let project_id = Uuid::new_v4();
    let pid = project_id.to_string();
    let owner_id = Uuid::new_v4();
    let member_id = Uuid::new_v4();
    let label_viewer_id = Uuid::new_v4();
    let label_a = Uuid::new_v4();
    let label_b = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", version, name, slug) VALUES ($1, 1, 'ViewerScope', $2)"#,
    )
    .bind(project_id)
    .bind(format!("vs-{project_id}"))
    .execute(&pool)
    .await?;

    for (uid, email) in [
        (owner_id, format!("owner-{owner_id}@example.com")),
        (member_id, format!("member-{member_id}@example.com")),
        (
            label_viewer_id,
            format!("lview-{label_viewer_id}@example.com"),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", version, email, name, slug) VALUES ($1, 1, $2, 'Test User', $3)"#,
        )
        .bind(uid)
        .bind(&email)
        .bind(format!("user-{uid}"))
        .execute(&pool)
        .await?;
    }

    for (lid, name, slug) in [
        (label_a, "team-a", format!("team-a-{label_a}")),
        (label_b, "team-b", format!("team-b-{label_b}")),
    ] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", version, "projectId", name, slug, color)
               VALUES ($1, 1, $2, $3, $4, '#3b82f6')"#,
        )
        .bind(lid)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .execute(&pool)
        .await?;
    }

    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, color, "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "isArchived")
           VALUES ($1, 1, $2, 'Investigating', $3, '#dc2626', 1, TRUE, FALSE, FALSE, FALSE)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .bind(format!("inv-{inc_state}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, color, "order", "isArchived")
           VALUES ($1, 1, $2, 'Sev1', $3, '#ef4444', 1, FALSE)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .bind(format!("sev1-{inc_sev}"))
    .execute(&pool)
    .await?;

    // Seed 2 older readable incidents (1 public, 1 private owned by member) BEFORE 22 newer
    // private incidents owned by nobody/owner — putting readable rows past LIMIT 20!
    let base_time = Utc::now() - ChronoDuration::hours(5);
    let public_inc = Uuid::new_v4();
    let member_private_inc = Uuid::new_v4();
    for (idx, (id, title, is_private)) in [
        (public_inc, "Older Public Incident", false),
        (member_private_inc, "Member Private Incident", true),
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query(
            r#"INSERT INTO "Incident"
                   ("_id", version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "isPrivate", "declaredAt", "createdAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $9)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(title)
        .bind(format!("inc-{id}"))
        .bind(inc_state)
        .bind(inc_sev)
        .bind((idx + 1) as i32)
        .bind(is_private)
        .bind(base_time + ChronoDuration::minutes(idx as i64))
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerUser" ("_id", version, "projectId", "incidentId", "userId")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(member_private_inc)
    .bind(member_id)
    .execute(&pool)
    .await?;

    let mut hidden_private_inc = Uuid::nil();
    for i in 0..22_i32 {
        let id = Uuid::new_v4();
        if i == 0 {
            hidden_private_inc = id;
        }
        sqlx::query(
            r#"INSERT INTO "Incident"
                   ("_id", version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "isPrivate", "declaredAt", "createdAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, TRUE, $8, $8)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(format!("Hidden Private Incident #{i}"))
        .bind(format!("hidden-inc-{id}"))
        .bind(inc_state)
        .bind(inc_sev)
        .bind(100 + i)
        .bind(base_time + ChronoDuration::minutes(10 + i64::from(i)))
        .execute(&pool)
        .await?;
    }

    // Seed an AIRun investigation on the hidden private incident and one on the public incident.
    let hidden_run = Uuid::new_v4();
    let public_run = Uuid::new_v4();
    for (run_id, inc_id, tldr, offset_min) in [
        (public_run, public_inc, "Public root cause", 1_i64),
        (
            hidden_run,
            hidden_private_inc,
            "Secret private root cause",
            5_i64,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "AIRun"
                   ("_id", version, "projectId", "runType", status, "analysisTldr", "triggeredByIncidentId", "createdAt")
               VALUES ($1, 1, $2, 'Investigation', 'Completed', $3, $4, $5)"#,
        )
        .bind(run_id)
        .bind(project_id)
        .bind(tldr)
        .bind(inc_id)
        .bind(base_time + ChronoDuration::hours(2) + ChronoDuration::minutes(offset_min))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentFeed"
                   (version, "projectId", "incidentId", "aiRunId", "incidentFeedEventType", "displayColor", "feedInfoInMarkdown")
               VALUES (1, $1, $2, $3, 'RootCause', '#000000', $4)"#,
        )
        .bind(project_id)
        .bind(inc_id)
        .bind(run_id)
        .bind(format!("## Root cause\n{tldr}, as the timeline tells it."))
        .execute(&pool)
        .await?;
    }
    sqlx::query(r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ($1, $2)"#)
        .bind(public_inc)
        .bind(label_a)
        .execute(&pool)
        .await?;

    // Seed 22 newer private alerts + 1 older public alert (testing Alert LIMIT-after-RBAC).
    let alert_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", version, "projectId", name, color, "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "isArchived")
           VALUES ($1, 1, $2, 'Triggered', '#f59e0b', 1, TRUE, FALSE, FALSE, FALSE)"#,
    )
    .bind(alert_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", version, "projectId", name, slug, color, "order", "isArchived")
           VALUES ($1, 1, $2, 'High', $3, '#ef4444', 1, FALSE)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .bind(format!("asev-{alert_sev}"))
    .execute(&pool)
    .await?;

    let public_alert = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert"
               ("_id", version, "projectId", title, "currentAlertStateId", "alertSeverityId", "alertNumber", "isPrivate", "createdAt")
           VALUES ($1, 1, $2, 'Older Public Alert', $3, $4, 1, FALSE, $5)"#,
    )
    .bind(public_alert)
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev)
    .bind(base_time)
    .execute(&pool)
    .await?;
    for i in 0..22_i32 {
        sqlx::query(
            r#"INSERT INTO "Alert"
                   ("_id", version, "projectId", title, "currentAlertStateId", "alertSeverityId", "alertNumber", "isPrivate", "createdAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, TRUE, $7)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(format!("Hidden Private Alert #{i}"))
        .bind(alert_state)
        .bind(alert_sev)
        .bind(100 + i)
        .bind(base_time + ChronoDuration::minutes(10 + i64::from(i)))
        .execute(&pool)
        .await?;
    }

    // Seed 22 alphabetically-earlier monitors in label_b ("aa-00".."aa-21") + 1 monitor in
    // label_a ("zz-readable-monitor") so sorting by name ASC puts the readable monitor at index 23!
    let mon_status = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", version, "projectId", name, slug, color, "isOperationalState", priority)
           VALUES ($1, 1, $2, 'Operational', $3, '#22c55e', TRUE, 1)"#,
    )
    .bind(mon_status)
    .bind(project_id)
    .bind(format!("op-{mon_status}"))
    .execute(&pool)
    .await?;

    for i in 0..22_i32 {
        let mid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
               VALUES ($1, 1, $2, $3, $4, 'Website', $5)"#,
        )
        .bind(mid)
        .bind(project_id)
        .bind(format!("aa-hidden-monitor-{i:02}"))
        .bind(format!("mon-b-{mid}"))
        .bind(mon_status)
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#)
            .bind(mid)
            .bind(label_b)
            .execute(&pool)
            .await?;
    }
    let readable_monitor = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
           VALUES ($1, 1, $2, 'zz-readable-monitor', $3, 'Website', $4)"#,
    )
    .bind(readable_monitor)
    .bind(project_id)
    .bind(format!("mon-a-{readable_monitor}"))
    .bind(mon_status)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#)
        .bind(readable_monitor)
        .bind(label_a)
        .execute(&pool)
        .await?;

    // 1. ProjectMember is offered incident/alert/investigation tools and sees BOTH readable
    //    incidents (past index 20!) and ZERO hidden private incidents.
    let member_props = user_props(
        project_id,
        member_id,
        vec![UserPermission::allow("ProjectMember")],
    );
    let offered = offered_tool_names(&member_props, true);
    for expected in [
        "query_incidents",
        "get_incident_timeline",
        "query_alerts",
        "get_ai_investigation",
        "search_docs",
    ] {
        assert!(offered.iter().any(|t| t == expected), "missing {expected}");
    }

    let member_exec = PgClickHouseToolExecutor::new(
        pool.clone(),
        None,
        ToolCallerContext {
            project_id,
            user_id: Some(member_id),
            ai_run_id: None,
            allow_mutations: false,
            shared_report_of: None,
        },
    )
    .with_viewer_resource_access(Arc::clone(&service), member_props.clone());

    let incs = member_exec
        .execute_observability_tool(&pid, "query_incidents", &args_map(json!({ "limit": 20 })))
        .await?;
    assert_eq!(incs.row_count, Some(2), "{}", incs.text);
    assert!(
        incs.text.starts_with("Incidents, last 168h (2 total)\n"),
        "{}",
        incs.text
    );
    for (id, is_read) in [
        (public_inc, true),
        (member_private_inc, true),
        (hidden_private_inc, false),
    ] {
        assert_eq!(
            incs.text.contains(&id.to_string()),
            is_read,
            "{}",
            incs.text
        );
    }

    // Hidden private incident timeline reads as not found; readable one succeeds.
    let hidden_tl = member_exec
        .execute_observability_tool(
            &pid,
            "get_incident_timeline",
            &args_map(json!({ "incidentId": hidden_private_inc.to_string() })),
        )
        .await?;
    assert_eq!(
        hidden_tl.text,
        format!("Incident {hidden_private_inc} was not found in this project.")
    );
    assert_eq!(hidden_tl.row_count, Some(0));

    let public_tl = member_exec
        .execute_observability_tool(
            &pid,
            "get_incident_timeline",
            &args_map(json!({ "incidentId": public_inc.to_string() })),
        )
        .await?;
    assert!(
        public_tl
            .text
            .starts_with("Incident #1 timeline (1 entry)\n- at=")
            && public_tl
                .text
                .contains("Public root cause, as the timeline tells it."),
        "{}",
        public_tl.text
    );

    // Alerts: public alert past index 20 is returned; 22 hidden private alerts are excluded.
    let alerts = member_exec
        .execute_observability_tool(&pid, "query_alerts", &args_map(json!({ "limit": 20 })))
        .await?;
    assert_eq!(alerts.row_count, Some(1), "{}", alerts.text);
    assert!(
        alerts.text.starts_with(&format!(
            "Alerts, last 24h (1 found)\n- id={public_alert} | "
        )),
        "{}",
        alerts.text
    );

    // 2. Label-scoped Viewer (ReadProjectMonitor on label_a only) gets `query_monitors` and
    //    retrieves `zz-readable-monitor` even though 22 label_b monitors sort ahead of it!
    let label_props = user_props(
        project_id,
        label_viewer_id,
        vec![UserPermission::allow("ReadProjectMonitor").with_labels([label_a.to_string()])],
    );
    assert!(offered_tool_names(&label_props, false)
        .iter()
        .any(|t| t == "query_monitors"));
    let label_exec = PgClickHouseToolExecutor::new(
        pool.clone(),
        None,
        ToolCallerContext {
            project_id,
            user_id: Some(label_viewer_id),
            ai_run_id: None,
            allow_mutations: false,
            shared_report_of: None,
        },
    )
    .with_viewer_resource_access(Arc::clone(&service), label_props);

    let mons = label_exec
        .execute_observability_tool(&pid, "query_monitors", &args_map(json!({ "limit": 20 })))
        .await?;
    // A note on monitors that nothing has checked yet stands between the heading and the list.
    let listed = format!("\n- id={readable_monitor} | name=zz-readable-monitor | ");
    assert!(
        mons.text.starts_with("Monitors (1 found)\n") && mons.text.contains(&listed),
        "{}",
        mons.text
    );

    // 3. The same questions of a member held back by labels and of a server admin, and what
    //    OneUptime AI found out about an incident, which stands on the page of whoever may
    //    open it: a member reads it whole, though the run is nobody's.
    let as_viewer = |user_id: Uuid, props: InteractionProps| {
        PgClickHouseToolExecutor::new(
            pool.clone(),
            None,
            ToolCallerContext {
                project_id,
                user_id: Some(user_id),
                ai_run_id: None,
                allow_mutations: false,
                shared_report_of: None,
            },
        )
        .with_viewer_resource_access(Arc::clone(&service), props)
    };
    let labelled_exec = as_viewer(
        label_viewer_id,
        user_props(
            project_id,
            label_viewer_id,
            vec![UserPermission::allow("ProjectMember").with_labels([label_a.to_string()])],
        ),
    );
    let admin_exec = as_viewer(
        owner_id,
        InteractionProps::master_admin(Some(owner_id.to_string())),
    );
    for (who, exec, incidents, alerts, reads_the_hidden) in [
        ("a member", &member_exec, 2, "1 found", false),
        ("a labelled member", &labelled_exec, 1, "0 found", false),
        ("a server admin", &admin_exec, 24, "10 of 23", true),
    ] {
        let read = async |tool: &'static str, asked: Value| {
            exec.execute_observability_tool(&pid, tool, &args_map(asked))
                .await
                .map(|outcome| outcome.text)
        };
        let told = read("query_incidents", json!({ "state": "active" })).await?;
        assert!(
            told.starts_with(&format!("Active incidents ({incidents} total)\n")),
            "{who}: {told}"
        );
        let told = read("query_alerts", json!({ "state": "active" })).await?;
        assert!(
            told.starts_with(&format!("Active alerts ({alerts})\n")),
            "{who}: {told}"
        );
        let of_the_public = json!({ "incidentId": public_inc.to_string() });
        let told = read("get_incident_timeline", of_the_public.clone()).await?;
        assert!(
            told.starts_with("Incident #1 timeline (1 entry)\n"),
            "{who}: {told}"
        );

        let told = read("get_ai_investigation", of_the_public).await?;
        assert!(
            told.starts_with("AI investigation for Incident #1 (1 run)\nThe latest investigation COMPLETED and posted the root cause analysis below."),
            "{who}: {told}"
        );
        assert!(
            told.ends_with(&format!(
                "--- Posted root cause analysis (run {public_run}) ---\n## Root cause\nPublic root cause, as the timeline tells it."
            )),
            "{who}: {told}"
        );
        let told = read(
            "get_ai_investigation",
            json!({ "incidentId": hidden_private_inc.to_string() }),
        )
        .await?;
        if reads_the_hidden {
            assert!(told.contains("Secret private root cause"), "{who}: {told}");
        } else {
            assert_eq!(
                told, "Error: incident not found (or you do not have access to it).",
                "{who}"
            );
        }
    }

    Ok(())
}

#[tokio::test]
async fn lookup_context_names_the_attributes_of_what_whoever_asks_may_read() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    crate::shared_reads::install();
    const CH_TABLES: [&str; 2] = ["LogItemV3", "SpanItemV3"];
    let Some((ch_db, ch)) = ou_db_ch::testing::fresh_clickhouse_tables(&CH_TABLES).await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let pid = project_id.to_string();
    let allowed_svc = Uuid::new_v4();
    let hidden_svc = Uuid::new_v4();
    let ai_chat_svc = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", version, name, slug) VALUES ($1, 1, 'LookupScope', $2)"#,
    )
    .bind(project_id)
    .bind(format!("ls-{project_id}"))
    .execute(&pool)
    .await?;

    for (service, name) in [
        (allowed_svc, "Checkout"),
        (hidden_svc, "Payroll"),
        (ai_chat_svc, "Claude Chat"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", version, "projectId", name, slug) VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(service)
        .bind(project_id)
        .bind(name)
        .bind(format!("service-{service}"))
        .execute(&pool)
        .await?;
    }
    let label = Uuid::new_v4();
    sqlx::query(
        r##"INSERT INTO "Label" ("_id", version, "projectId", name, slug, color) VALUES ($1, 1, $2, 'shop', $3, '#000000')"##,
    )
    .bind(label)
    .bind(project_id)
    .bind(format!("shop-{label}"))
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "ServiceLabel" ("serviceId", "labelId") VALUES ($1, $2)"#)
        .bind(allowed_svc)
        .bind(label)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "LlmObservabilityConnection"
               ("_id", version, "projectId", "serviceId", provider, secrets, name, "conversationReaders")
           VALUES ($1, 1, $2, $3, 'claude-enterprise', '{}', 'Claude Ent', 'admins')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(ai_chat_svc)
    .execute(&pool)
    .await?;

    let now = Utc::now();
    let retention = ch_date_str(now + ChronoDuration::days(30));

    let log_ndjson = [
        json!({
            "projectId": pid,
            "primaryEntityId": allowed_svc.to_string(),
            "primaryEntityType": "Service",
            "time": ch_time_str(now - ChronoDuration::minutes(5)),
            "timeUnixNano": 1_u64,
            "severityText": "INFO",
            "severityNumber": 9_i32,
            "body": "allowed log",
            "traceId": "t1",
            "spanId": "s1",
            "attributes": { "allowed.log.key": "ok" },
            "attributeKeys": ["allowed.log.key"],
            "entityKeys": [],
            "retentionDate": retention,
            "_id": Uuid::new_v4().to_string(),
            "createdAt": ch_date_str(now),
        }),
        json!({
            "projectId": pid,
            "primaryEntityId": hidden_svc.to_string(),
            "primaryEntityType": "Service",
            "time": ch_time_str(now - ChronoDuration::minutes(4)),
            "timeUnixNano": 2_u64,
            "severityText": "INFO",
            "severityNumber": 9_i32,
            "body": "hidden log",
            "traceId": "t2",
            "spanId": "s2",
            "attributes": { "secret.hidden_service.key": "nope" },
            "attributeKeys": ["secret.hidden_service.key"],
            "entityKeys": [],
            "retentionDate": retention,
            "_id": Uuid::new_v4().to_string(),
            "createdAt": ch_date_str(now),
        }),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");
    ch.insert_json_each_row_bytes("LogItemV3", log_ndjson.as_bytes())
        .await?;

    let span_ndjson = [
        json!({
            "projectId": pid,
            "primaryEntityId": allowed_svc.to_string(),
            "primaryEntityType": "Service",
            "startTime": ch_time_str(now - ChronoDuration::minutes(5)),
            "endTime": ch_time_str(now - ChronoDuration::minutes(5) + ChronoDuration::milliseconds(10)),
            "startTimeUnixNano": 1000_u64,
            "endTimeUnixNano": 11_000_000_u64,
            "durationUnixNano": 10_000_000_u64,
            "traceId": "tr1",
            "spanId": "sp1",
            "parentSpanId": "",
            "name": "GET /orders",
            "kind": "SPAN_KIND_SERVER",
            "statusCode": 0_i32,
            "statusMessage": "",
            "hasException": false,
            "isRootSpan": true,
            "attributes": { "allowed.span.key": "1" },
            "attributeKeys": ["allowed.span.key"],
            "entityKeys": [],
            "retentionDate": retention,
            "_id": Uuid::new_v4().to_string(),
            "createdAt": ch_date_str(now),
        }),
        json!({
            "projectId": pid,
            "primaryEntityId": ai_chat_svc.to_string(),
            "primaryEntityType": "Service",
            "startTime": ch_time_str(now - ChronoDuration::minutes(4)),
            "endTime": ch_time_str(now - ChronoDuration::minutes(4) + ChronoDuration::milliseconds(10)),
            "startTimeUnixNano": 2000_u64,
            "endTimeUnixNano": 12_000_000_u64,
            "durationUnixNano": 10_000_000_u64,
            "traceId": "tr2",
            "spanId": "sp2",
            "parentSpanId": "",
            "name": "claude.chat",
            "kind": "SPAN_KIND_CLIENT",
            "statusCode": 0_i32,
            "statusMessage": "",
            "hasException": false,
            "isRootSpan": true,
            "attributes": { "company.ai_chat.secret_key": "private" },
            "attributeKeys": ["company.ai_chat.secret_key"],
            "entityKeys": [],
            "retentionDate": retention,
            "_id": Uuid::new_v4().to_string(),
            "createdAt": ch_date_str(now),
        }),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");
    ch.insert_json_each_row_bytes("SpanItemV3", span_ndjson.as_bytes())
        .await?;

    let server = ch_db.server();
    let ch_client: Arc<dyn ClickHouseQueryClient> = Arc::new(HttpClickHouseQueryClient::new(
        server.base_url.clone(),
        server.username.clone(),
        server.password.clone(),
        ch_db.database(),
    )?);
    let oneuptime = PgClickHouseToolExecutor::new(
        pool.clone(),
        Some(ch_client),
        ToolCallerContext {
            project_id,
            user_id: None,
            ai_run_id: None,
            allow_mutations: false,
            shared_report_of: None,
        },
    );
    let labelled = oneuptime.clone().with_viewer_resource_access(
        Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        )),
        user_props(
            project_id,
            Uuid::new_v4(),
            vec![UserPermission::allow("ProjectMember").with_labels([label.to_string()])],
        ),
    );
    let of_the_chats = oneuptime.clone().reading_company_ai_chats();
    for (who, tools, log_keys, span_keys) in [
        (
            "a person who reads one service",
            &labelled,
            "allowed.log.key",
            "allowed.span.key",
        ),
        (
            "OneUptime itself",
            &oneuptime,
            "allowed.log.key\nsecret.hidden_service.key",
            "allowed.span.key",
        ),
        (
            "OneUptime, of the company's AI chats too",
            &of_the_chats,
            "allowed.log.key\nsecret.hidden_service.key",
            "allowed.span.key\ncompany.ai_chat.secret_key",
        ),
    ] {
        for (telemetry, keys) in [("Log", log_keys), ("Trace", span_keys)] {
            let arguments = json!({ "type": "attributeKeys", "telemetryType": telemetry });
            let told = tools
                .execute_observability_tool(&pid, "lookup_context", &args_map(arguments))
                .await?;
            let found = keys.lines().count();
            assert_eq!(
                told.text,
                format!("{telemetry} attribute keys ({found} found)\n{keys}"),
                "{who}"
            );
        }
    }

    Ok(())
}
