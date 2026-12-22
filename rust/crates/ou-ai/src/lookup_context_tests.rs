use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Value};
use uuid::Uuid;

use super::{key_source, keys_settings, keys_sql, lookup_context, LookupContextAccess};
use crate::telemetry_read_scope::TelemetryScope;
use crate::toolbox::ClickHouseQueryClient;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct StubClickHouse {
    rows: Vec<Value>,
}

#[async_trait]
impl ClickHouseQueryClient for StubClickHouse {
    async fn query_json_rows(&self, _sql: &str) -> Result<Vec<Value>, String> {
        Ok(self.rows.clone())
    }
}

#[tokio::test]
async fn lookup_context_covers_services_metrics_attribute_keys_viewer_scopes_and_privacy(
) -> TestResult {
    // KeySource + SQL + settings for mutable metric vs plain log
    let mut_src = key_source("Metric", Some("oneuptime.incident.duration")).ok_or("mutable src")?;
    assert!(mut_src.keeps_versions);
    let mut_sql = keys_sql(
        mut_src,
        Uuid::new_v4(),
        Some("oneuptime.incident.duration"),
        "2026-01-01T00:00:00.000Z",
        &["primaryEntityId IN ('abc')".to_string()],
    );
    assert!(mut_sql.contains("argMax"));
    assert!(keys_settings(mut_src)
        .iter()
        .all(|(k, _)| *k != "max_rows_to_read"));

    let log_src = key_source("Log", None).ok_or("log src")?;
    assert!(!log_src.keeps_versions);
    assert!(keys_settings(log_src)
        .iter()
        .any(|(k, _)| *k == "max_rows_to_read"));
    assert!(key_source("Profile", None).is_none());

    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let suffix = project_id.simple().to_string();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'LC Proj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("lc-{suffix}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'CheckoutApi', $3)"#,
    )
    .bind(svc_id)
    .bind(project_id)
    .bind(format!("chk-{suffix}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MetricType" ("_id", "version", "projectId", "name")
           VALUES ($1, 1, $2, 'http.server.duration')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    // Seed a restricted company-AI connection so SpanItemV3 privacy exclusion runs!
    sqlx::query(
        r#"INSERT INTO "LlmObservabilityConnection"
             ("_id", "version", "projectId", "name", "provider", "serviceId", "conversationReaders", "secrets")
           VALUES ($1, 1, $2, 'Claude', 'claude-enterprise', $3, 'owners-and-admins', '{}')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(svc_id)
    .execute(&pool)
    .await?;

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let mut root_props = InteractionProps::root();
    root_props.tenant_id = Some(project_id.to_string());

    let ch = StubClickHouse {
        rows: vec![json!({ "keys": ["http.route", "http.method", "service.name", "  "] })],
    };

    // Invalid lookup type
    assert!(lookup_context(
        &pool,
        Some(&ch),
        project_id,
        &json!({ "type": "bogus" }),
        LookupContextAccess {
            viewer: None,
            telemetry_scopes: None,
            reads_company_ai_chats: true,
        }
    )
    .await
    .is_err());

    // Services & metricNames BOTH with viewer (PgService) and without viewer (raw SQL)
    let svc_viewer = lookup_context(
        &pool,
        None,
        project_id,
        &json!({ "type": "services", "nameSearch": "Checkout" }),
        LookupContextAccess {
            viewer: Some((&service, &root_props)),
            telemetry_scopes: None,
            reads_company_ai_chats: true,
        },
    )
    .await?;
    assert_eq!(svc_viewer.row_count, Some(1));

    let svc_raw = lookup_context(
        &pool,
        None,
        project_id,
        &json!({ "type": "services", "nameSearch": "Checkout" }),
        LookupContextAccess {
            viewer: None,
            telemetry_scopes: None,
            reads_company_ai_chats: true,
        },
    )
    .await?;
    assert_eq!(svc_raw.row_count, Some(1));

    let met_viewer = lookup_context(
        &pool,
        None,
        project_id,
        &json!({ "type": "metricNames", "nameSearch": "http" }),
        LookupContextAccess {
            viewer: Some((&service, &root_props)),
            telemetry_scopes: None,
            reads_company_ai_chats: true,
        },
    )
    .await?;
    assert_eq!(met_viewer.row_count, Some(1));

    let met_raw = lookup_context(
        &pool,
        None,
        project_id,
        &json!({ "type": "metricNames", "nameSearch": "http" }),
        LookupContextAccess {
            viewer: None,
            telemetry_scopes: None,
            reads_company_ai_chats: true,
        },
    )
    .await?;
    assert_eq!(met_raw.row_count, Some(1));

    // attributeKeys: invalid telemetryType, Profile (empty keys), missing ClickHouse, Trace with scope + company AI exclusion
    assert!(lookup_context(
        &pool,
        Some(&ch),
        project_id,
        &json!({ "type": "attributeKeys", "telemetryType": "Invalid" }),
        LookupContextAccess {
            viewer: None,
            telemetry_scopes: None,
            reads_company_ai_chats: true,
        }
    )
    .await
    .is_err());

    let profile_res = lookup_context(
        &pool,
        None,
        project_id,
        &json!({ "type": "attributeKeys", "telemetryType": "Profile" }),
        LookupContextAccess {
            viewer: None,
            telemetry_scopes: None,
            reads_company_ai_chats: true,
        },
    )
    .await?;
    assert_eq!(profile_res.row_count, Some(0));

    let mut scopes = BTreeMap::new();
    scopes.insert(
        "SpanItemV3".to_string(),
        TelemetryScope {
            readable_ids: Some(vec![svc_id.to_string()]),
            blocked_ids: Vec::new(),
        },
    );
    let trace_res = lookup_context(
        &pool,
        Some(&ch),
        project_id,
        &json!({ "type": "attributeKeys", "telemetryType": "Trace", "nameSearch": "http" }),
        LookupContextAccess {
            viewer: None,
            telemetry_scopes: Some(&scopes),
            reads_company_ai_chats: false,
        },
    )
    .await?;
    assert_eq!(trace_res.row_count, Some(2));

    // Missing table in scopes -> refused
    assert!(lookup_context(
        &pool,
        Some(&ch),
        project_id,
        &json!({ "type": "attributeKeys", "telemetryType": "Metric", "metricName": "cpu" }),
        LookupContextAccess {
            viewer: None,
            telemetry_scopes: Some(&scopes),
            reads_company_ai_chats: true,
        }
    )
    .await
    .is_err());
    Ok(())
}
