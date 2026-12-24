//! An incident that OneUptime AI analysed, on a server as `ou_app::compose` builds it: how long
//! it waited is among the metrics that a person charts (#17978), and what is around it is told
//! before the first question (#17985), also what was changed in its cloud a moment ago (#18100).
//! And an alert on a late table: which run failed, and what is late upstream (#18162).

use std::sync::Arc;

use async_trait::async_trait;
use axum::http::{StatusCode, Uri};
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use ou_ai::investigation_facts::install_investigation_facts;
use ou_ai::run_limits::PgAiRunLimitsReader;
use ou_ai::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{
    execute_queued_ai_run, ClickHouseQueryClient, HttpClickHouseQueryClient, QueuedRunServices,
    StopReason, AI_ALERT_INVESTIGATION_FEATURE, AI_INCIDENT_INVESTIGATION_FEATURE,
};
use ou_app::investigation_facts::ServerInvestigationFacts;
use ou_cache::{AtomicCacheBackend, CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{DbError, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::cloud_reads::look_back::{LookBackDeps, LOOK_BACK_MAX_DURATION};
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use parking_lot::Mutex;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::data_observability_agent::ENCRYPTION_SECRET;
use crate::support::{
    compose, image, mounted, on_a_stack_of_its_own, post_json, rows_once, signed_in_owner,
    Services, TestResult,
};

const METRIC: &str = "oneuptime.incident.time-to-rca";

/// A model that answers at once, whatever it is asked, and keeps what it was asked.
#[derive(Debug, Default)]
struct AnswersAtOnce {
    asked: Mutex<Vec<AiLogRequest>>,
}

impl AnswersAtOnce {
    /// What the investigation of an incident or an alert is asked first.
    fn first_question(&self) -> TestResult<String> {
        let asked = self.asked.lock();
        let first = asked.iter().find(|request| {
            request.feature == AI_INCIDENT_INVESTIGATION_FEATURE
                || request.feature == AI_ALERT_INVESTIGATION_FEATURE
        });
        let question = first.and_then(|request| request.messages.get(1));
        let question = question.ok_or("the model was not asked")?;
        Ok(question.content.clone())
    }
}

#[async_trait]
impl ProjectLlm for AnswersAtOnce {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
        log.total_tokens = 100;
        self.asked.lock().push(request);
        Ok(AiLogResponse {
            content: "**Summary**: the disk of web-1 is full.".to_string(),
            stop_reason: Some(StopReason::Stop),
            tool_calls: None,
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: log,
        })
    }
}

/// Does the investigation `run`, as a worker of its queue does.
async fn investigate(
    pool: &PgPool,
    clickhouse: Option<Arc<dyn ClickHouseQueryClient>>,
    run: Uuid,
    model: &Arc<AnswersAtOnce>,
) -> TestResult {
    let worker = QueuedRunServices {
        pool: pool.clone(),
        clickhouse,
        project_llm: Arc::clone(model) as Arc<dyn ProjectLlm>,
        run_limits: Arc::new(PgAiRunLimitsReader::new(pool.clone())),
        external_mcp: None,
        model_service: None,
        remediation: None,
        recording_sample_percent: 0,
    };
    execute_queued_ai_run(&worker, Some(run), None, None).await?;
    Ok(())
}

#[test]
fn how_long_an_incident_waited_for_its_analysis_is_on_the_charts() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let tables = ["MutableMetricItem"];
        let Some((database, clickhouse)) = fresh_clickhouse_tables(&tables).await? else {
            return Ok(());
        };
        let env = services.env(&[
            ("CLICKHOUSE_DATABASE", database.database()),
            ("ENCRYPTION_SECRET", ENCRYPTION_SECRET),
        ]);
        let pool = services.db.connect().await?;
        let project = Uuid::new_v4();
        let cookie = signed_in_owner(&pool, &env, Uuid::new_v4(), project).await?;
        let files = image()?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;

        // It was opened ten minutes ago, and a worker has taken its investigation.
        let (incident, run): (Uuid, Uuid) = sqlx::query_as(
            r#"WITH state AS (
                 INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order", "isCreatedState")
                 VALUES (1, $1, 'Investigating', 'investigating', '#ef4444', 1, TRUE) RETURNING "_id"),
               severity AS (
                 INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
                 VALUES (1, $1, 'Sev1', 'sev1', '#ef4444', 1) RETURNING "_id"),
               incident AS (
                 INSERT INTO "Incident" (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "createdAt")
                 SELECT 1, $1, 'Checkout is down', 'checkout-is-down', state."_id", severity."_id",
                        now() - interval '10 minutes'
                   FROM state, severity
                 RETURNING "_id")
               INSERT INTO "AIRun" (version, "projectId", "runType", status, "triggeredByIncidentId", "startedAt")
               SELECT 1, $1, 'Investigation', 'Running', incident."_id", now() FROM incident
               RETURNING "triggeredByIncidentId", "_id""#,
        )
        .bind(project)
        .fetch_one(&pool)
        .await?;
        investigate(&pool, None, run, &Arc::default()).await?;

        let waited = format!(
            "SELECT DISTINCT (value >= 600 AND value < 900) AS counts,
                    attributes['aiInvestigated'] AS by_ai
               FROM MutableMetricItem
              WHERE name = '{METRIC}' AND primaryEntityId = '{incident}'"
        );
        let waited = rows_once(&clickhouse, &waited, 1).await?;
        assert_eq!(waited, [json!({ "counts": 1, "by_ai": "true" })]);

        // Whoever makes a chart finds it, with its unit.
        let project = project.to_string();
        let owner = [("cookie", cookie.as_str()), ("tenantid", project.as_str())];
        let query = json!({
            "query": { "name": METRIC },
            "select": { "name": true, "unit": true },
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let unit = loop {
            let path = "/api/metric-type/get-list?skip=0&limit=10";
            let listed = post_json(&server.router, path, &query, &owner).await?;
            assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
            let listed = listed.json()?;
            // It is listed once its first point is written.
            if let Some(metric) = listed["data"].get(0) {
                break metric["unit"].clone();
            }
            if std::time::Instant::now() > deadline {
                return Err("the metric is not listed".into());
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        };
        assert_eq!(unit, "seconds");
        Ok(())
    })
}

/// The open case that names the host of an incident is told, and what is down on its cloud; a case
/// that is set apart from a reader of the incident is not.
#[test]
fn an_investigation_is_told_which_case_names_its_host_and_what_is_down_on_its_cloud() -> TestResult
{
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let env = services.env(&[("ENCRYPTION_SECRET", ENCRYPTION_SECRET)]);
        let pool = services.db.connect().await?;
        let files = image()?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;

        let [project, incident, run, host] = [(); 4].map(|()| Uuid::new_v4());
        let [cloud, case, payroll] = [(); 3].map(|()| Uuid::new_v4());
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r##"INSERT INTO "Project" ("_id", version, name, slug)
                VALUES ('{project}', 1, 'Shop', 'shop-{project}');
                INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, color, "order", "isCreatedState")
                VALUES ('{project}', 1, '{project}', 'Investigating', 'investigating', '#ef4444', 1, TRUE);
                INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, color, "order")
                VALUES ('{project}', 1, '{project}', 'Sev1', 'sev1', '#ef4444', 1);
                INSERT INTO "Incident" ("_id", version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId")
                VALUES ('{incident}', 1, '{project}', 'Checkout is down', 'checkout-is-down', '{project}', '{project}'),
                       ('{payroll}', 1, '{project}', 'Payroll was read', 'payroll-was-read', '{project}', '{project}');
                INSERT INTO "Host" ("_id", version, "projectId", name, slug, "hostIdentifier")
                VALUES ('{host}', 1, '{project}', 'web-1', 'web-1', 'web-1');
                INSERT INTO "IncidentHost" ("incidentId", "hostId") VALUES ('{incident}', '{host}');
                INSERT INTO "OpenStackCloud" ("_id", version, "projectId", name, slug)
                VALUES ('{cloud}', 1, '{project}', 'prod-eu', 'prod-eu');
                INSERT INTO "IncidentOpenStackCloud" ("incidentId", "openStackCloudId")
                VALUES ('{incident}', '{cloud}');
                INSERT INTO "OpenStackResource" (version, "projectId", "openStackCloudId", kind, "externalId", name, "regionName", "hypervisorName", status, "instanceCount", "lastSeenAt")
                VALUES (1, '{project}', '{cloud}', 'Hypervisor', 'RegionOne/compute-01', 'compute-01', 'RegionOne', 'compute-01', 'down', 3, now());
                INSERT INTO "SecurityCaseStatus" ("_id", version, "projectId", name, slug, color, "order", "isNewStatus")
                VALUES ('{project}', 1, '{project}', 'New', 'new', '#ef4444', 1, TRUE);
                INSERT INTO "SecurityCasePriority" ("_id", version, "projectId", name, slug, color, "order")
                VALUES ('{project}', 1, '{project}', 'High', 'high', '#f97316', 2);
                INSERT INTO "SecurityCase" ("_id", version, "projectId", title, "caseNumberWithPrefix", "securityCaseStatusId", "securityCasePriorityId", "incidentId", entities, "lastDetectedAt")
                VALUES ('{case}', 1, '{project}', 'Brute force on web-1', 'SC-2', '{project}', '{project}', NULL, '[{{"type": "Host", "value": "WEB-1"}}]', now()),
                       ('{payroll}', 1, '{project}', 'Payroll was read on web-1', 'SC-3', '{project}', '{project}', '{payroll}', '[{{"type": "Host", "value": "web-1"}}]', now());
                INSERT INTO "Label" ("_id", version, "projectId", name, slug, color)
                VALUES ('{payroll}', 1, '{project}', 'Payroll', 'payroll', '#000000');
                INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ('{payroll}', '{payroll}');
                INSERT INTO "Team" ("_id", version, "projectId", name, slug)
                VALUES ('{payroll}', 1, '{project}', 'Payroll', 'payroll');
                INSERT INTO "TeamPermission" ("_id", version, "projectId", "teamId", permission, scope, "isBlockPermission")
                VALUES ('{payroll}', 1, '{project}', '{payroll}', 'ReadSecurityCase', 'All', FALSE);
                INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ('{payroll}', '{payroll}');
                INSERT INTO "AIRun" ("_id", version, "projectId", "runType", status, "triggeredByIncidentId", "startedAt")
                VALUES ('{run}', 1, '{project}', 'Investigation', 'Running', '{incident}', now());"##
        )))
        .execute(&pool)
        .await?;

        let model = Arc::new(AnswersAtOnce::default());
        investigate(&pool, None, run, &model).await?;
        let question = model.first_question()?;
        for told in [
            format!("- SC-2 (securityCaseId \"{case}\") \"Brute force on web-1\" - status \"New\", priority \"High\", naming the host \"web-1\" (resourceId \"{host}\")."),
            "What reads as down, failed or full on OpenStack cloud \"prod-eu\" right now".to_string(),
            "- Hypervisor \"compute-01\" on \"RegionOne\": down, holding 3 instances.".to_string(),
        ] {
            assert!(question.contains(&told), "{told}\nis not in:\n{question}");
        }
        assert!(!question.contains("SC-3"), "{question}");
        Ok(())
    })
}

/// An AWS in whose CloudTrail somebody stopped the machine i-0abc in the Region eu-west-1.
async fn aws_that_stopped_a_machine(at: DateTime<Utc>) -> TestResult<Clouds> {
    let trail = move |uri: Uri| async move {
        let mut events = Vec::new();
        if uri.path().starts_with("/aws/cloudtrail/eu-west-1") {
            events.push(json!({
                "EventId": "e-stop", "EventName": "StopInstances", "Username": "alice",
                "EventSource": "ec2.amazonaws.com", "EventTime": at.timestamp(),
                "Resources": [{ "ResourceType": "AWS::EC2::Instance", "ResourceName": "i-0abc" }],
                "CloudTrailEvent": json!({ "eventID": "e-stop" }).to_string(),
            }));
        }
        Json(json!({ "Events": events }))
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let app = Router::new().fallback(trail);
    tokio::spawn(async move { axum::serve(listener, app).await });
    let keys = AwsKeys {
        access_key_id: "AKIASERVER".to_string(),
        secret_access_key: "server-secret".to_string(),
        session_token: None,
    };
    Ok(Clouds::local(&base, keys)?)
}

/// Somebody stopped the machine of an incident three minutes before it was opened. No regular read
/// of the account has come to that, and the investigation is told.
#[tokio::test]
async fn an_investigation_is_told_what_was_changed_in_the_cloud_just_before_its_incident(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (telemetry, clickhouse) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["ChangeEventV1"]).await?);
    let opened = Utc::now() - Duration::minutes(5);
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let facts = ServerInvestigationFacts {
        service: Arc::new(service),
        pool: pool.clone(),
        clickhouse: clickhouse.clone(),
        clouds: Some(LookBackDeps {
            pool: pool.clone(),
            clickhouse,
            clouds: aws_that_stopped_a_machine(opened - Duration::minutes(3)).await?,
            claims: Arc::clone(&cache) as Arc<dyn AtomicCacheBackend>,
            cache: cache as Arc<dyn CacheBackend>,
            env: EnvSource::new(),
            encryption_secret: ENCRYPTION_SECRET.to_string(),
            previous_encryption_secret: None,
            max_duration: LOOK_BACK_MAX_DURATION,
        }),
    };
    assert!(install_investigation_facts(Arc::new(facts)));

    let [project, incident, run, connection, machine] = [(); 5].map(|()| Uuid::new_v4());
    let secrets = json!({ "secretAccessKey": "reader-secret" }).to_string();
    let secrets = ou_crypto::encrypt(&secrets, ENCRYPTION_SECRET);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r##"INSERT INTO "Project" ("_id", version, name, slug)
            VALUES ('{project}', 1, 'Shop', 'shop-{project}');
            INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, color, "order", "isCreatedState")
            VALUES ('{project}', 1, '{project}', 'Investigating', 'investigating', '#ef4444', 1, TRUE);
            INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, color, "order")
            VALUES ('{project}', 1, '{project}', 'Sev1', 'sev1', '#ef4444', 1);
            INSERT INTO "Incident" ("_id", version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "createdAt")
            VALUES ('{incident}', 1, '{project}', 'Checkout is down', 'checkout-is-down', '{project}', '{project}', '{opened}');
            INSERT INTO "CloudConnection" ("_id", version, "projectId", name, provider, config, secrets, "isEnabled", "pullState")
            VALUES ('{connection}', 1, '{project}', 'Production AWS', 'aws',
                    '{{"authMethod": "aws-access-key", "accessKeyId": "AKIAREADER", "regions": "eu-west-1"}}',
                    '{secrets}', TRUE, '{{"accounts": ["111122223333"]}}');
            INSERT INTO "CloudResource" ("_id", version, "projectId", name, slug, "resourceIdentifier", "cloudResourceKind", "cloudProvider", "providerResourceId", "cloudRegion", "cloudAccountId", "cloudConnectionId")
            VALUES ('{machine}', 1, '{project}', 'web-1', 'web-1', 'web-1', 'resource', 'aws',
                    'arn:aws:ec2:eu-west-1:111122223333:instance/i-0abc', 'eu-west-1', '111122223333', '{connection}');
            INSERT INTO "IncidentCloudResource" ("incidentId", "cloudResourceId") VALUES ('{incident}', '{machine}');
            INSERT INTO "AIRun" ("_id", version, "projectId", "runType", status, "triggeredByIncidentId", "startedAt")
            VALUES ('{run}', 1, '{project}', 'Investigation', 'Running', '{incident}', now());"##
    )))
    .execute(&pool)
    .await?;

    let server = telemetry.server();
    let reads = HttpClickHouseQueryClient::new(
        server.base_url.clone(),
        server.username.clone(),
        server.password.clone(),
        telemetry.database(),
    )?;
    let model = Arc::new(AnswersAtOnce::default());
    investigate(&pool, Some(Arc::new(reads)), run, &model).await?;
    let question = model.first_question()?;
    let (_, changes) = question
        .split_once("\n# Recent changes\n")
        .ok_or_else(|| format!("no changes in:\n{question}"))?;
    assert!(
        changes.contains("ec2:StopInstances on web-1"),
        "it is not in:\n{changes}"
    );
    Ok(())
}

/// The run that left a table late is told before the first question, without the password that its
/// error holds, and the table upstream that is late too; the deploys that could not be read are not
/// told as none.
#[tokio::test]
async fn an_alert_on_a_late_table_is_investigated_from_the_run_that_failed_and_the_table_upstream(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let facts = ServerInvestigationFacts {
        service: Arc::new(service),
        pool: pool.clone(),
        clickhouse: ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?,
        clouds: None,
    };
    assert!(install_investigation_facts(Arc::new(facts)));

    let [project, alert, run, store] = [(); 4].map(|()| Uuid::new_v4());
    let [raw, revenue, build, writer] = [(); 4].map(|()| Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r##"INSERT INTO "Project" ("_id", version, name, slug)
            VALUES ('{project}', 1, 'Shop', 'shop-{project}');
            INSERT INTO "AlertState" ("_id", version, "projectId", name, color, "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
            VALUES ('{project}', 1, '{project}', 'Identified', '#ef4444', 1, TRUE, FALSE, FALSE);
            INSERT INTO "AlertSeverity" ("_id", version, "projectId", name, slug, color, "order")
            VALUES ('{project}', 1, '{project}', 'High', 'high', '#ef4444', 1);
            INSERT INTO "Alert" ("_id", version, "projectId", title, "currentAlertStateId", "alertSeverityId", "createdAt")
            VALUES ('{alert}', 1, '{project}', 'daily_revenue is late', '{project}', '{project}', now() - interval '10 minutes');
            INSERT INTO "DataStore" ("_id", version, "projectId", name, "storeKey", kind)
            VALUES ('{store}', 1, '{project}', 'Warehouse', 'manual:wh', 'PostgreSQL');
            INSERT INTO "DataAsset" ("_id", version, "projectId", "dataStoreId", "dataStoreName", "assetKey", "schemaName", name, "updateIntervalInSeconds", "lastChangedAt", "lastCollectedAt")
            VALUES ('{raw}', 1, '{project}', '{store}', 'Warehouse', 'raw.orders', 'raw', 'orders', 3600, now() - interval '24 hours', now()),
                   ('{revenue}', 1, '{project}', '{store}', 'Warehouse', 'analytics.daily_revenue', 'analytics', 'daily_revenue', 3600, now() - interval '24 hours', now());
            INSERT INTO "DataPipeline" ("_id", version, "projectId", "jobNamespace", "jobName", "pipelineKey")
            VALUES ('{build}', 1, '{project}', 'airflow', 'dbt_build', 'airflow/dbt_build');
            INSERT INTO "DataPipelineRun" (version, "projectId", "dataPipelineId", "runId", state, "startedAt", "errorMessage")
            VALUES (1, '{project}', '{build}', 'run-1', 'FAIL', now() - interval '3 hours', 'refused with password=Kf83hSjw92Lq');
            INSERT INTO "DataAssetLineage" (version, "projectId", "upstreamDataAssetId", "downstreamDataAssetId", "dataPipelineId", "edgeKey", source, "firstSeenAt", "lastSeenAt")
            VALUES (1, '{project}', '{raw}', '{revenue}', '{build}', 'e1', 'Pipeline', now(), now());
            INSERT INTO "Service" ("_id", version, "projectId", name, slug)
            VALUES ('{writer}', 1, '{project}', 'orders-api', 'orders-api');
            INSERT INTO "DataAssetUsage" (version, "projectId", "dataAssetId", "dataStoreId", "serviceId", "serviceName", "accessKind", "usageKey", "callCount", "errorCount", "firstSeenAt", "lastSeenAt")
            VALUES (1, '{project}', '{revenue}', '{store}', '{writer}', 'orders-api', 'Write', 'orders-api:Write', 120, 3, now(), now() - interval '1 hour');
            INSERT INTO "DataAlert" (version, "projectId", "alertId", "dataAssetId")
            VALUES (1, '{project}', '{alert}', '{revenue}');
            INSERT INTO "AIRun" ("_id", version, "projectId", "runType", status, "triggeredByAlertId", "startedAt")
            VALUES ('{run}', 1, '{project}', 'Investigation', 'Running', '{alert}', now());"##
    )))
    .execute(&pool)
    .await?;

    let model = Arc::new(AnswersAtOnce::default());
    investigate(&pool, None, run, &model).await?;
    let question = model.first_question()?;
    let (_, data) = question
        .split_once("\n\n## Data Observability: this is a data alert\n")
        .ok_or_else(|| format!("nothing is told of its data in:\n{question}"))?;
    for told in [
        "- The table: analytics.daily_revenue (Warehouse) is late by 22 hours",
        "  - orders-api: 120 writes, 3 of them failed; last seen 1 hour ago (",
        "\n- The deploys and other changes of those services could not be read, so ",
        "  Upstream, what it is built from: 1 table, 1 with a problem.\n  - raw.orders, 1 step up: late by 22 hours.",
        "- The pipeline airflow/dbt_build writes this table. Its runs since the day before the alert, newest first:\n  - FAIL, started 3 hours ago (",
        ", error: refused with password",
    ] {
        assert!(data.contains(told), "{told}\nis not in:\n{data}");
    }
    for never in ["Kf83hSjw92Lq", "No deploy"] {
        assert!(!question.contains(never), "{never} is in:\n{question}");
    }
    Ok(())
}
