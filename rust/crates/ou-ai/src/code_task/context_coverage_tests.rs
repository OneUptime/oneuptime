use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::{
    DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission, UserType,
};
use serde_json::{json, Value};
use uuid::Uuid;

use super::*;
use crate::code_task::telemetry::{LogLine, LogSearch, TelemetryReads, TraceSpan};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct StubTelemetry {
    empty_profile: bool,
    fail_profile: bool,
}

#[async_trait]
impl TelemetryReads for StubTelemetry {
    async fn trace_spans(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        _trace_id: &str,
        _limit: u32,
    ) -> Result<Vec<TraceSpan>, DbError> {
        Ok(vec![TraceSpan {
            span_id: "span-1".to_string(),
            parent_span_id: String::new(),
            name: "POST /checkout".to_string(),
            duration_unix_nano: 420_000_000.0,
            is_error: true,
            start_time_unix_nano: 1_700_000_000_000_000_000.0,
            end_time_unix_nano: 1_700_000_000_420_000_000.0,
            attributes: HashMap::from([("http.status_code".to_string(), "500".to_string())]),
            primary_entity_id: None,
        }])
    }

    async fn log_lines(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        _search: &LogSearch,
    ) -> Result<Vec<LogLine>, DbError> {
        Ok(vec![LogLine {
            time: Some(Utc::now()),
            severity: "ERROR".to_string(),
            body: "db connection refused".to_string(),
            trace_id: "0123456789abcdef0123456789abcdef".to_string(),
            span_id: "span-1".to_string(),
        }])
    }

    async fn profile_types(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        _body: &Value,
    ) -> Result<Value, DbError> {
        if self.fail_profile {
            return Err(DbError::NotAuthorized("no profile perm".to_string()));
        }
        Ok(json!({
            "profileTypes": [{"profileType": "cpu", "unit": "nanoseconds", "sampleCount": 1000}]
        }))
    }

    async fn function_list(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        _body: &Value,
    ) -> Result<Value, DbError> {
        if self.fail_profile {
            return Err(DbError::NotAuthorized("no profile perm".to_string()));
        }
        Ok(json!({
            "functions": [{
                "functionName": "parseOrder",
                "fileName": "src/parse.ts",
                "selfValue": 420.0,
                "totalValue": 650.0,
                "sampleCount": 420.0
            }]
        }))
    }

    async fn function_focus(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        _body: &Value,
    ) -> Result<Value, DbError> {
        if self.fail_profile {
            return Err(DbError::NotAuthorized("no profile perm".to_string()));
        }
        if self.empty_profile {
            return Ok(json!({"totalValue": 0.0, "selfValue": 0.0}));
        }
        Ok(json!({
            "lineNumber": 88.0,
            "selfValue": 420.0,
            "totalValue": 650.0,
            "sampleCount": 420.0,
            "windowTotal": 1000.0,
            "windowSampleCount": 1000.0,
            "truncated": false,
            "callers": {"functionName": "parseOrder", "children": []},
            "callees": {"functionName": "parseOrder", "fileName": "src/parse.ts", "frameType": "app", "children": []}
        }))
    }
}

fn owner_props(project_id: Uuid) -> InteractionProps {
    let mut props = InteractionProps {
        user_type: UserType::User,
        tenant_id: Some(project_id.to_string()),
        user_id: Some(Uuid::new_v4().to_string()),
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

#[test]
fn pure_context_helpers_cover_validation_and_formatting_edges() -> Result<(), DbError> {
    assert!(context_not_served_message("Trace").contains("a trace"));
    assert!(context_not_served_message("Logs").contains("a log search"));
    assert!(context_not_served_message("Profile").contains("a profile"));

    // Logs validation edges + valid logs
    let svc = Uuid::new_v4().to_string();
    let logs = read_list(Some(&json!([
        {"type": "Logs", "search": "timeout", "hours": "24", "serviceId": svc},
        {"type": "Logs", "search": "timeout", "hours": 24, "serviceId": svc},
        {"type": "Trace", "traceId": "0123456789ABCDEF"}
    ])))?;
    assert_eq!(logs.len(), 2);

    assert!(read_list(Some(&json!([{"type": "Logs", "search": "x", "hours": 99}]))).is_err());
    assert!(read_list(Some(
        &json!([{"type": "Logs", "search": "x", "serviceId": "bad"}])
    ))
    .is_err());
    assert!(read_list(Some(&json!(["not-an-object"]))).is_err());
    assert!(read_list(Some(&json!([{"type": "File", "path": "/"}]))).is_err());
    assert!(read_list(Some(&json!([{"type": "File", "path": "a\x00b"}]))).is_err());
    assert!(read_list(Some(&json!([{"type": "File", "path": "x".repeat(600)}]))).is_err());
    assert!(read_list(Some(&json!([{"type": "Note", "text": "x".repeat(5000)}]))).is_err());
    assert!(read_list(Some(&json!([{
        "type": "Profile", "serviceId": svc, "functionName": "f", "fileName": "a".repeat(600)
    }])))
    .is_err());
    assert!(read_list(Some(&json!([{
        "type": "Profile", "serviceId": svc, "functionName": "f", "profileType": "p".repeat(80)
    }])))
    .is_err());
    assert!(read_list(Some(&json!([{
        "type": "Profile", "serviceId": svc, "functionName": "f", "startTime": "bad"
    }])))
    .is_err());

    assert_eq!(record_title("Incident", "", "Down"), "Incident: Down");
    assert_eq!(record_title("Incident", "#5", "Down"), "Incident #5: Down");
    assert!(cap_snapshot(&"a".repeat(MAX_SNAPSHOT_LENGTH + 20)).contains("truncated"));
    assert_eq!(describe_url("not a url"), "not a url");

    Ok(())
}

#[tokio::test]
async fn context_builder_live_pg_builds_all_record_and_telemetry_context_types() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );

    let project_id = Uuid::new_v4();
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    let alert_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let mon_status = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let service_id = Uuid::new_v4();
    let exception_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'CtxProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("ctx-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Investigating', 'inv', '#ff0000', 1, TRUE)"#,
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
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "description", "rootCause", "currentIncidentStateId", "incidentSeverityId", "incidentNumber")
           VALUES ($1, 1, $2, 'Checkout Outage', 'checkout-outage', 'Users cannot pay', 'Pool exhausted', $3, $4, 42)"#,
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
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "description", "currentAlertStateId", "alertSeverityId", "alertNumber")
           VALUES ($1, 1, $2, 'High Latency', 'p99 > 5s', $3, $4, 7)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "priority")
           VALUES ($1, 1, $2, 'Operational', 'operational', '#00ff00', TRUE, 1)"#,
    )
    .bind(mon_status)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "description", "currentMonitorStatusId")
           VALUES ($1, 1, $2, 'Checkout API', 'checkout-api', 'API', 'Checks /health', $3)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(mon_status)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'checkout', 'checkout')"#,
    )
    .bind(service_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TelemetryException" (
               "_id", "version", "projectId", "primaryEntityId", "exceptionType", "message",
               "stackTrace", "fingerprint", "occuranceCount", "firstSeenAt", "lastSeenAt",
               "environment", "isResolved", "lastSeenInRelease"
           ) VALUES ($1, 1, $2, $3, 'TypeError', 'cannot read property id', 'TypeError\n  at pay (src/pay.ts:10)', 'fp-ctx', 12, NOW(), NOW(), 'production', FALSE, 'v1.0.0')"#,
    )
    .bind(exception_id)
    .bind(project_id)
    .bind(service_id)
    .execute(&pool)
    .await?;

    let props = owner_props(project_id);
    let telemetry = StubTelemetry {
        empty_profile: false,
        fail_profile: false,
    };
    let builder = ContextBuilder {
        db: &db,
        props: &props,
        project_id,
        telemetry: Some(&telemetry),
        source_maps: Some(&pool),
    };

    let now = Utc::now();
    let inputs = vec![
        ContextInput::Note {
            text: "Focus on retry loop".to_string(),
        },
        ContextInput::Link {
            url: "https://example.com/runbook".to_string(),
            title: None,
        },
        ContextInput::File {
            path: "src/pay.ts".to_string(),
        },
        ContextInput::Record {
            kind: "Incident",
            id: incident_id,
        },
        ContextInput::Record {
            kind: "Alert",
            id: alert_id,
        },
        ContextInput::Record {
            kind: "Exception",
            id: exception_id,
        },
        ContextInput::Record {
            kind: "Monitor",
            id: monitor_id,
        },
        ContextInput::Trace {
            trace_id: "0123456789abcdef0123456789abcdef".to_string(),
        },
        ContextInput::Logs {
            search: "refused".to_string(),
            hours: 24,
            service_id: Some(service_id),
        },
        ContextInput::Profile(ProfileInput {
            service_id,
            function_name: "parseOrder".to_string(),
            file_name: Some("src/parse.ts".to_string()),
            profile_type: Some("cpu".to_string()),
            window: ProfileWindowInput::LastHours(1),
            before: Some((
                now - chrono::Duration::hours(2),
                now - chrono::Duration::hours(1),
            )),
        }),
    ];
    let built = builder.build(&inputs).await?;
    assert_eq!(built.len(), 10);
    assert_eq!(
        built[3].get("type").and_then(Value::as_str),
        Some("Incident")
    );
    assert_eq!(built[4].get("type").and_then(Value::as_str), Some("Alert"));
    assert_eq!(
        built[5].get("type").and_then(Value::as_str),
        Some("Exception")
    );
    assert_eq!(
        built[6].get("type").and_then(Value::as_str),
        Some("Monitor")
    );
    assert_eq!(
        built[9].get("type").and_then(Value::as_str),
        Some("Profile")
    );

    // Missing incident / no telemetry reader / empty profile / forbidden profile error paths
    assert!(builder
        .build(&[ContextInput::Record {
            kind: "Incident",
            id: Uuid::new_v4()
        }])
        .await
        .is_err());

    let no_tel_builder = ContextBuilder {
        telemetry: None,
        ..builder
    };
    assert!(no_tel_builder
        .build(&[ContextInput::Trace {
            trace_id: "0123456789abcdef".to_string()
        }])
        .await
        .is_err());

    let empty_prof = StubTelemetry {
        empty_profile: true,
        fail_profile: false,
    };
    let empty_prof_builder = ContextBuilder {
        telemetry: Some(&empty_prof),
        ..builder
    };
    assert!(empty_prof_builder
        .build(&[ContextInput::Profile(ProfileInput {
            service_id,
            function_name: "idle".to_string(),
            file_name: None,
            profile_type: None,
            window: ProfileWindowInput::LastHours(1),
            before: None,
        })])
        .await
        .is_err());

    let fail_prof = StubTelemetry {
        empty_profile: false,
        fail_profile: true,
    };
    let fail_prof_builder = ContextBuilder {
        telemetry: Some(&fail_prof),
        ..builder
    };
    assert!(fail_prof_builder
        .build(&[ContextInput::Profile(ProfileInput {
            service_id,
            function_name: "secret".to_string(),
            file_name: None,
            profile_type: None,
            window: ProfileWindowInput::LastHours(1),
            before: None,
        })])
        .await
        .is_err());

    Ok(())
}
