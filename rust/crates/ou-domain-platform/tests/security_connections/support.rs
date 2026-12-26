//! A server over databases of the test's own, and the products it is connected to.

use crate::common::stored_jobs::StoredJobs;
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::{ChParamType, ClickHouseClient, QuerySettings, Statement};
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::security_connections::platform_health::SCHEDULER_JOB;
use ou_domain_platform::security_connections::run_executor::RUN_JOB;
use ou_domain_platform::security_connections::source_alerts::SECURITY_CASE_SOURCE_ALERTS_JOB;
use ou_domain_platform::security_connections::SecurityConnections;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::security_detection::SecurityDetectionAndOpsExecutor;
use ou_jobs::PgJobQueue;
use ou_security_connectors::testing::{answer, json_of, path_of, query_of, FakeApi};
use ou_security_connectors::{iso, HttpRequest, HttpResponse};
use ou_testkit::{TestClickHouseDatabase, TestPgDatabase};
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub const OKTA_URL: &str = "https://acme.okta.com";
pub const OKTA_TOKEN: &str = "00Zx9QkLm3VpR7tWyB2nHc5JdF8gS4aE6uK1oP0iNv";
pub const FALCON_SECRET: &str = "Zq3vT8kLmN5pR7sU2wXyA4bC6dE9fGhJ";
pub const SECOPS_INSTANCE: &str = "projects/acme-security/locations/us/instances/3f0c8b2a";
pub const SECOPS_TOKEN: &str = "ya29.c.b0AXv0zTFakePlatformSecOpsToken";
const GOOGLE_TOKEN_URI: &str = "https://oauth2.googleapis.com/token";

pub struct Server {
    pub pool: PgPool,
    pub clickhouse: ClickHouseClient,
    pub deps: ExecutorDeps,
    pub project: Uuid,
    _postgres: TestPgDatabase,
    _events: TestClickHouseDatabase,
}

/// A server with one project; `None` to skip.
pub async fn server() -> TestResult<Option<Server>> {
    let Some((postgres, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let Some((events, clickhouse)) =
        ou_db_ch::testing::fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?
    else {
        return Ok(None);
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "connections-test-encryption-secret-0123456789".to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::new(service),
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_clickhouse(clickhouse.clone());
    let project = add_project(&pool).await?;
    Ok(Some(Server {
        pool,
        clickhouse,
        deps,
        project,
        _postgres: postgres,
        _events: events,
    }))
}

/// A project that can hold cases.
pub async fn add_project(pool: &PgPool) -> TestResult<Uuid> {
    let project = Uuid::new_v4();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{project}', 'Connections', '{s}', 1, 'System', now(), now());
           INSERT INTO "SecurityCaseStatus" ("_id", "projectId", "name", "slug", "color", "order", "isNewStatus", "isClosedStatus", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{project}', 'New', 'new-{s}', '#ef4444', 1, true, false, 1, 'System', now(), now());
           INSERT INTO "SecurityCasePriority" ("_id", "projectId", "name", "slug", "color", "order", "isCriticalPriority", "isHighPriority", "isMediumPriority", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{project}', 'High', 'high-{s}', '#f97316', 2, false, true, false, 1, 'System', now(), now());"#,
        s = project.simple()
    )))
    .execute(pool)
    .await?;
    Ok(project)
}

impl Server {
    /// Its connections, whose products are all `api`.
    pub fn connections(&self, api: &Arc<FakeApi>) -> SecurityConnections {
        SecurityConnections::new(self.deps.clone()).with_transport(api.clone())
    }

    /// Its worker, for the jobs of its connections, whose products are all `api`.
    pub async fn worker(&self, api: &Arc<FakeApi>) -> TestResult<StoredJobs> {
        let executor = Arc::new(
            SecurityDetectionAndOpsExecutor::new(self.deps.clone())
                .with_connector_transport(api.clone()),
        );
        let mut executors = DomainExecutorRegistry::ported_only();
        for job in [SCHEDULER_JOB, RUN_JOB, SECURITY_CASE_SOURCE_ALERTS_JOB] {
            executors.register_job(job, executor.clone());
        }
        StoredJobs::with(executors, &self.deps).await
    }

    /// A connection to `provider`, made an hour ago.
    pub async fn connect(&self, provider: &str, config: Value, secrets: Value) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityEventConnection" ("_id", "version", "projectId", "name", "provider",
                   "config", "secrets", "isEnabled", "pollIntervalInMinutes", "caseMinimumSeverity",
                   "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Production', $3, $4, $5, true, 5, 'High', 'System',
                       NOW() - INTERVAL '1 hour', NOW())"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(provider)
        .bind(config)
        .bind(secrets.to_string())
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    pub async fn connect_okta(&self) -> TestResult<Uuid> {
        self.connect(
            "okta",
            json!({ "orgUrl": OKTA_URL }),
            json!({ "apiToken": OKTA_TOKEN }),
        )
        .await
    }

    /// Sets columns of a connection's row.
    pub async fn change(&self, connection: Uuid, set: &str) -> TestResult {
        let sql =
            format!(r#"UPDATE "SecurityEventConnection" SET {set} WHERE "_id" = '{connection}'"#);
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The rows of a query of one JSON column.
    pub async fn rows(&self, sql: &str) -> TestResult<Vec<Value>> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(|row| Ok(row.try_get(0)?)).collect()
    }

    /// A connection's row.
    pub async fn connection(&self, id: Uuid) -> TestResult<Value> {
        let sql =
            format!(r#"SELECT to_jsonb(c) FROM "SecurityEventConnection" c WHERE "_id" = '{id}'"#);
        Ok(self.rows(&sql).await?.pop().unwrap_or_default())
    }

    /// The connection's runs, oldest first.
    pub async fn runs(&self, connection: Uuid) -> TestResult<Vec<Value>> {
        self.rows(&format!(
            r#"SELECT to_jsonb(r) FROM "SecurityEventConnectionRun" r
               WHERE "securityEventConnectionId" = '{connection}' ORDER BY "createdAt", "_id""#
        ))
        .await
    }

    /// The security events stored, oldest first.
    pub async fn events(&self) -> TestResult<Vec<Value>> {
        let mut read = Statement::from_sql("SELECT * FROM ");
        read.push_identifier(self.clickhouse.database());
        read.push_sql(".SecurityEventItemV1 WHERE projectId = ");
        read.push_param(ChParamType::String, self.project.to_string());
        read.push_sql(" ORDER BY time, eventUid");
        Ok(self
            .clickhouse
            .query_statement_json_values(&read, &QuerySettings::background())
            .await?)
    }
}

/// A member of a row, as text.
pub fn text<'a>(row: &'a Value, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or_default()
}

pub fn minutes_ago(minutes: i64) -> DateTime<Utc> {
    Utc::now() - Duration::minutes(minutes)
}

/// An event of Okta's System Log.
pub fn okta_event(uuid: &str, published: DateTime<Utc>) -> Value {
    json!({
        "uuid": uuid,
        "published": iso(published),
        "eventType": "user.session.start",
        "severity": "INFO",
        "displayMessage": "User login to Okta",
        "actor": { "type": "User", "alternateId": "alice@example.com" },
        "client": { "ipAddress": "203.0.113.5" },
        "outcome": { "result": "SUCCESS" }
    })
}

/// An Okta whose log holds `events`, whatever it is asked for.
pub fn okta(events: Vec<Value>) -> Arc<FakeApi> {
    FakeApi::new(move |_, _| Ok(answer(200, &json!(events))))
}

/// A Google Cloud service account's key of the test's own, as a person pastes it.
pub fn secops_key() -> TestResult<String> {
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_RSA_SHA256)?;
    Ok(json!({
        "type": "service_account",
        "client_email": "reader@acme-security.iam.gserviceaccount.com",
        "private_key": key.serialize_pem(),
        "token_uri": GOOGLE_TOKEN_URI
    })
    .to_string())
}

/// A rule's detection in Google SecOps, made at `created`, of what happened at `detected`.
pub fn secops_detection(id: &str, created: DateTime<Utc>, detected: DateTime<Utc>) -> Value {
    json!({
        "id": id,
        "type": "RULE_DETECTION",
        "createdTime": iso(created),
        "detectionTime": iso(detected),
        "detection": [{
            "ruleName": "Suspicious LLMNR traffic",
            "ruleId": "ru_7b0c1e5a",
            "alertState": "ALERTING",
            "ruleLabels": [{ "key": "severity", "value": "High" }]
        }],
        "collectionElements": [{ "label": "e", "references": [{ "event": {
            "metadata": { "eventType": "NETWORK_CONNECTION" },
            "principal": { "hostname": "ws-042", "ip": ["10.20.0.42"] }
        } }] }]
    })
}

/// A Google SecOps whose rules made `detections`, whatever it is asked for: no curated rule found
/// anything, and the alerts view is quiet.
pub fn secops(detections: Vec<Value>) -> Arc<FakeApi> {
    let respond = move |request: &HttpRequest| -> HttpResponse {
        if request.url == GOOGLE_TOKEN_URI {
            return answer(
                200,
                &json!({ "access_token": SECOPS_TOKEN, "expires_in": 3599 }),
            );
        }
        let path = path_of(request);
        if path.ends_with(":legacySearchDetections") {
            answer(200, &json!({ "detections": detections }))
        } else if path.ends_with(":countAllCuratedRuleSetDetections") {
            answer(200, &json!({}))
        } else if path.ends_with(":legacyFetchAlertsView") {
            answer(
                200,
                &json!([{ "complete": true, "baselineAlertsCount": 0 }]),
            )
        } else {
            answer(404, &json!({ "path": path }))
        }
    };
    FakeApi::new(move |request, _| Ok(respond(request)))
}

/// An alert of CrowdStrike Falcon's, of `severity` on `host`.
pub fn falcon_alert(id: &str, severity: &str, host: &str, created: DateTime<Utc>) -> Value {
    json!({
        "composite_id": id,
        "display_name": "Credential dumping",
        "description": "A process read another's memory.",
        "severity_name": severity,
        "created_timestamp": iso(created),
        "timestamp": iso(created),
        "device": { "hostname": host },
        "user_name": "alice"
    })
}

/// A Falcon with `alerts`, whatever it is asked for.
pub fn falcon(alerts: Vec<Value>) -> Arc<FakeApi> {
    let respond = move |request: &HttpRequest| -> HttpResponse {
        match path_of(request).as_str() {
            "/oauth2/token" => answer(
                201,
                &json!({ "access_token": "falcon-token", "expires_in": 1799 }),
            ),
            "/alerts/queries/alerts/v2" => {
                let ids: Vec<&Value> = alerts.iter().map(|a| &a["composite_id"]).collect();
                let page =
                    json!({ "pagination": { "total": ids.len(), "offset": 0, "limit": 1000 } });
                answer(200, &json!({ "meta": page, "resources": ids }))
            }
            "/alerts/entities/alerts/v2" => answer(200, &json!({ "resources": alerts })),
            other => answer(404, &json!({ "path": other })),
        }
    };
    FakeApi::new(move |request, _| Ok(respond(request)))
}

/// A Falcon that answers with those of its `alerts` that were created in the window it is asked
/// for.
pub fn falcon_by_window(alerts: Vec<Value>) -> Arc<FakeApi> {
    let respond = move |request: &HttpRequest| -> HttpResponse {
        let filter = query_of(request, "filter").unwrap_or_default();
        // `created_timestamp:>='…'+created_timestamp:<'…'`
        let bounds: Vec<&str> = filter.split('\'').skip(1).step_by(2).collect();
        let asked_for = json_of(request)["composite_ids"].clone();
        let is_asked_for = |alert: &&Value| match bounds.as_slice() {
            [start, end] => (*start..*end).contains(&text(alert, "created_timestamp")),
            _ => {
                (asked_for.as_array().into_iter().flatten()).any(|id| *id == alert["composite_id"])
            }
        };
        let asked: Vec<Value> = alerts.iter().filter(is_asked_for).cloned().collect();
        match path_of(request).as_str() {
            "/oauth2/token" => answer(
                201,
                &json!({ "access_token": "falcon-token", "expires_in": 1799 }),
            ),
            "/alerts/queries/alerts/v2" => {
                let ids: Vec<&Value> = asked.iter().map(|alert| &alert["composite_id"]).collect();
                let page =
                    json!({ "pagination": { "total": ids.len(), "offset": 0, "limit": 1000 } });
                answer(200, &json!({ "meta": page, "resources": ids }))
            }
            _ => answer(200, &json!({ "resources": asked })),
        }
    };
    FakeApi::new(move |request, _| Ok(respond(request)))
}
