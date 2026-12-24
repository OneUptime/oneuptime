//! What a cloud sends to a whole server, and what OneUptime's pages and jobs read of it then.

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{SecondsFormat, TimeDelta, Utc};
use ou_app::features::Composition;
use ou_app::ingest::build_otlp_runtime_for_composition;
use ou_app::workers;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use ou_domain_core::cloud_reads::aws_changes::CloudAuditRecord;
use ou_domain_core::cloud_reads::lanes::{CloudAuditSink, StoreAuditRecords};
use ou_domain_platform::cloud_audit_security_events::PlatformCloudAuditSink;
use ou_domain_platform::security_log_scan::scan_logs_for_security_events;
use ou_ingest::auth::{CloudStreamConnection, OidcClaims, TelemetryState};
use ou_testkit::TestClickHouseDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{
    composition, on_a_stack_of_its_own, post_json, rows_once, signing_key, Services, TestResult,
};

const ENCRYPTION_SECRET: &str = concat!("telemetry-protocols-", "encryption-0123456789");
const CLUSTER_KEY: &str = concat!("telemetry-protocols-", "cluster-0123456789");

/// The databases of an installation, and a project in them.
struct Installation {
    clickhouse: ClickHouseClient,
    pool: PgPool,
    project: Uuid,
    database: TestClickHouseDatabase,
    services: Services,
}

impl Installation {
    /// One whose ClickHouse holds `tables` only; `None` to skip.
    async fn with(tables: &[&str]) -> TestResult<Option<Self>> {
        let Some(services) = Services::start().await? else {
            return Ok(None);
        };
        let Some((database, clickhouse)) = fresh_clickhouse_tables(tables).await? else {
            return Ok(None);
        };
        let pool = services.db.connect().await?;
        let project = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Shop', $2)"#,
        )
        .bind(project)
        .bind(format!("shop-{project}"))
        .execute(&pool)
        .await?;
        Ok(Some(Self {
            clickhouse,
            pool,
            project,
            database,
            services,
        }))
    }

    /// What the server and the workers of the installation run on.
    async fn composition(&self) -> TestResult<Composition> {
        let settings = [
            ("CLICKHOUSE_DATABASE", self.database.database()),
            ("ENCRYPTION_SECRET", ENCRYPTION_SECRET),
            ("ONEUPTIME_SECRET", CLUSTER_KEY),
        ];
        composition(&self.services, &settings).await
    }
}

/// The logs a Google Cloud project streams are on the pages of the database and the function they
/// come from. An audit log's entry among them is one security event, found in the logs and read
/// through "Cloud audit logs" (#17446).
#[test]
fn a_google_cloud_projects_streamed_logs_are_on_the_pages_of_what_wrote_them() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let tables = [
            "LogItemV3",
            "SecurityEventItemV1",
            "ThreatIntelIndicatorItemV1",
        ];
        let Some(installation) = Installation::with(&tables).await? else {
            return Ok(());
        };
        let clickhouse = &installation.clickhouse;
        let composition = installation.composition().await?;
        // Google alone can sign a push: this route knows one, before the server's own log pipeline.
        let connection = Uuid::new_v4();
        let pusher = "push@acme.iam.gserviceaccount.com";
        let (state, keys, _, _, google) = TelemetryState::in_memory();
        keys.upsert_cloud_stream(CloudStreamConnection::gcp(
            connection.to_string(),
            installation.project.to_string(),
            "key",
            pusher,
        ));
        let claims = OidcClaims {
            audience: "key".to_string(),
            email: pusher.to_string(),
        };
        google.register_token("a-push", claims);
        let pipeline = build_otlp_runtime_for_composition(&composition, &signing_key())?.service;
        let routes = ou_ingest::secondary::router(state.with_otlp_service(Arc::clone(&pipeline)));

        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let entry = |log: &str, (kind, label): (&str, &str), payload: &str, said: Value| {
            let (label, name) = label.split_once('=').unwrap_or_default();
            json!({
                "logName": format!("projects/acme/logs/{log}"),
                "insertId": "i-1",
                "timestamp": now,
                "severity": "NOTICE",
                "resource": {
                    "type": kind,
                    "labels": { "project_id": "acme", "region": "us-central1", label: name },
                },
                payload: said,
            })
        };
        let database = ("cloudsql_database", "database_id=acme:orders");
        let deleted = json!({
            "@type": "type.googleapis.com/google.cloud.audit.AuditLog",
            "serviceName": "cloudsql.googleapis.com",
            "methodName": "cloudsql.instances.delete",
            "authenticationInfo": { "principalEmail": "jo@example.com" },
        });
        let audited = entry(
            "cloudaudit.googleapis.com%2Factivity",
            database,
            "protoPayload",
            deleted,
        );
        let line = entry(
            "cloudsql.googleapis.com%2Fpostgres.log",
            database,
            "textPayload",
            json!("disk is nearly full"),
        );
        let function = entry(
            "cloudfunctions.googleapis.com%2Fcloud-functions",
            ("cloud_function", "function_name=checkout"),
            "jsonPayload",
            json!({ "message": "slow", "ms": 912 }),
        );
        for (id, entry) in [("1", &audited), ("2", &line), ("3", &function)] {
            let push = json!({
                "message": {
                    "data": BASE64_STD.encode(entry.to_string()),
                    "messageId": id,
                    "message_id": id,
                    "publishTime": now,
                    "publish_time": now,
                },
                "subscription": "projects/acme/subscriptions/oneuptime",
            });
            let signed = [("authorization", "Bearer a-push")];
            let answer = post_json(&routes, "/gcp-pubsub/v1/logs", &push, &signed).await?;
            assert_eq!(answer.status, StatusCode::NO_CONTENT, "{}", answer.body);
        }
        pipeline.wal_writer.flush_and_drain(clickhouse).await?;

        // What each page's Logs tab asks for.
        let instance = "//cloudsql.googleapis.com/projects/acme/instances/orders";
        let audited_text = audited.to_string();
        for (name, value, lines) in [
            (
                "cloud.resource_id",
                instance,
                vec!["disk is nearly full", audited_text.as_str()],
            ),
            ("faas.name", "checkout", vec!["slow"]),
        ] {
            let logs = format!(
                "SELECT body, severityText FROM LogItemV3 WHERE attributes['resource.{name}'] = '{value}' \
                 AND attributes['resource.cloud.account.id'] = 'acme' AND attributes['resource.cloud.region'] = 'us-central1' ORDER BY body"
            );
            let asked: Vec<Value> = lines
                .iter()
                .map(|line| json!({ "body": line, "severityText": "Information" }))
                .collect();
            let read = rows_once(clickhouse, &logs, asked.len()).await?;
            assert_eq!(read, asked, "{name}");
        }
        let functions: Vec<String> =
            sqlx::query_scalar(r#"SELECT "name" FROM "ServerlessFunction" WHERE "projectId" = $1"#)
                .bind(installation.project)
                .fetch_all(&installation.pool)
                .await?;
        assert_eq!(functions, ["checkout"]);

        // The logs are looked through some seconds after they arrived.
        let settled =
            "ALTER TABLE LogItemV3Local UPDATE createdAt = createdAt - INTERVAL 1 MINUTE \
                       WHERE 1 SETTINGS mutations_sync = 1";
        clickhouse.execute(settled).await?;
        let since = Utc::now() - TimeDelta::minutes(4);
        sqlx::query(
            r#"INSERT INTO "SecurityLogSource" ("version", "projectId", "isEnabled", "cursor")
               VALUES (1, $1, TRUE, $2)"#,
        )
        .bind(installation.project)
        .bind(since.to_rfc3339_opts(SecondsFormat::Millis, true))
        .execute(&installation.pool)
        .await?;
        let deps = workers::executor_deps(&composition, false);
        let found = scan_logs_for_security_events(&deps, Duration::from_secs(60)).await?;
        assert_eq!(found.events_found, 1, "{found:?}");
        let events = "SELECT eventUid AS id, principalUser AS user, \
                      attributes['resource.labels.database_id'] AS database FROM SecurityEventItemV1";
        let event =
            json!({ "id": "gcp-audit:i-1", "user": "jo@example.com", "database": "acme:orders" });
        let stored = rows_once(clickhouse, events, 1).await?;
        assert_eq!(stored, std::slice::from_ref(&event));
        let read = StoreAuditRecords {
            project_id: installation.project,
            provider: "gcp".to_string(),
            connection_id: Some(connection),
            source_id: Uuid::new_v4(),
            records: vec![CloudAuditRecord {
                account_id: "acme".to_string(),
                record: audited,
            }],
            now: Utc::now(),
        };
        let read = PlatformCloudAuditSink::new(deps).store(read).await?;
        assert_eq!((read.records_read, read.events_found), (1, 0));
        assert_eq!(rows_once(clickhouse, events, 1).await?, [event]);
        Ok(())
    })
}
