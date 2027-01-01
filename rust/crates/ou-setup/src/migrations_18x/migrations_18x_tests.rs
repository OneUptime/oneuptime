//! Live PostgreSQL and mock-HTTP ClickHouse execution tests covering all 25
//! `18.0.0`..`18.7.0` data migrations (`migrations_18x/*`).

use super::clickhouse::parse_projection_names_from_definition;
use super::postgres_dashboards::{repair_hosts_dashboard_charts, repair_template_variable_scopes};
use super::postgres_working_hours::{
    can_fall_on_day_in_some_timezone, describe_windows, move_onto_day, read_stored_hours,
    DayOfWeek, StoredWindowState,
};
use super::{
    run_18x_data_migration, scope_template_variables_passed_over, ClickHouseMigrationContext,
};
use crate::data_migrations::{
    run_data_migrations, DataMigrationReport, DataMigrationStep, GlobalConfigUpdate,
};
use crate::global_config::CapacitySeed;
use crate::run_record::RunRecorder;
use crate::test_support::{allow, migrated, refuse, TestResult};
use chrono::{DateTime, TimeZone, Utc};
use ou_db_ch::{ClickHouseBaseline, ClusterTarget};
use ou_db_pg::testing::UnreadableRows;
use ou_tz::Tz;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::time::Duration;
use uuid::Uuid;

/// Reusable in-process HTTP mock for [`ClickHouseClient`] used across 18.x,
/// 17.x, and pre-17 ClickHouse migration tests.
pub(crate) mod mock_ch {
    use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;

    pub(crate) type SqlResponder = Arc<dyn Fn(&str, &str) -> (u16, String) + Send + Sync>;

    pub(crate) struct MockClickHouse {
        pub(crate) client: ClickHouseClient,
        recorded: Arc<Mutex<Vec<String>>>,
        server: JoinHandle<()>,
    }

    impl MockClickHouse {
        pub(crate) async fn start(
            responder: impl Fn(&str, &str) -> (u16, String) + Send + Sync + 'static,
        ) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let addr = listener.local_addr()?;
            let recorded: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
            let recorded_bg = Arc::clone(&recorded);
            let responder: SqlResponder = Arc::new(responder);

            let server = tokio::spawn(async move {
                while let Ok((mut stream, _)) = listener.accept().await {
                    let recorded_conn = Arc::clone(&recorded_bg);
                    let responder_conn = Arc::clone(&responder);
                    tokio::spawn(async move {
                        let Ok((path, body)) = read_http_request(&mut stream).await else {
                            return;
                        };
                        if let Ok(mut guard) = recorded_conn.lock() {
                            guard.push(body.clone());
                        }
                        let (status, resp_body) = responder_conn(&path, &body);
                        let reason = match status {
                            200 => "OK",
                            400 => "Bad Request",
                            500 => "Internal Server Error",
                            504 => "Gateway Timeout",
                            _ => "Error",
                        };
                        let response = format!(
                            "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                            resp_body.len()
                        );
                        let _ = stream.write_all(response.as_bytes()).await;
                        let _ = stream.shutdown().await;
                    });
                }
            });

            let mut cfg = ClickHouseConfig::new(format!("http://127.0.0.1:{}", addr.port()));
            cfg.database = "oneuptime".to_string();
            let client = ClickHouseClient::new(cfg)?;
            Ok(Self {
                client,
                recorded,
                server,
            })
        }

        pub(crate) fn statements(&self) -> Vec<String> {
            self.recorded.lock().map(|g| g.clone()).unwrap_or_default()
        }
    }

    impl Drop for MockClickHouse {
        fn drop(&mut self) {
            self.server.abort();
        }
    }

    async fn read_http_request(
        stream: &mut tokio::net::TcpStream,
    ) -> Result<(String, String), std::io::Error> {
        let mut buf = Vec::with_capacity(2048);
        let mut chunk = [0u8; 2048];
        let header_end = loop {
            let n = stream.read(&mut chunk).await?;
            if n == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "eof before http headers",
                ));
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };

        let header_text = String::from_utf8_lossy(&buf[..header_end]).into_owned();
        let path = header_text
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .unwrap_or("/")
            .to_string();
        let mut content_len: usize = 0;
        for line in header_text.lines().skip(1) {
            if let Some((k, v)) = line.split_once(':') {
                if k.trim().eq_ignore_ascii_case("content-length") {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
        }

        while buf.len() < header_end + content_len {
            let n = stream.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        let body_end = (header_end + content_len).min(buf.len());
        let body = String::from_utf8_lossy(&buf[header_end..body_end]).into_owned();
        Ok((path, body))
    }
}

const CH_18X_MIGRATIONS: &[&str] = &[
    "AddMonitorStepIdToMetricTable",
    "LeaveStaleMarkersOutOfMetricRollups",
    "UnpinDayPartitionsFromLongestRetention",
    "UnpinMonthPartitionsFromLongestRetention",
    "DropReplacedHistogramProjections",
    "RoundTtlToDayOnNetworkTrafficTables",
    "MaterializeSecurityScanArrivalIndexes",
    "DefaultAttributeKeysToMapKeys",
    "TightenRumSessionIdBloomFilter",
    "DropTraceByIdAndExceptionGroupProjections",
    "LetLightweightDeletesRebuildProjections",
    "SetMeasuredCodecsOnTelemetryColumns",
    "MaterializeAttributeMapKeysIndex",
];

fn make_ch_18x_responder(mode: &'static str) -> impl Fn(&str, &str) -> (u16, String) + Send + Sync {
    move |_path: &str, sql: &str| {
        if mode == "missing" {
            if sql.contains("FROM system.tables") {
                return (200, "{\"found\":0}\n".to_string());
            }
            if sql.contains("FROM system.merge_tree_settings") {
                return (200, "{\"found\":0}\n".to_string());
            }
            return (200, String::new());
        }

        if mode == "error" && sql.trim_start().starts_with("ALTER TABLE") {
            return (
                500,
                "Code: 47. DB::Exception: simulated alter failure".to_string(),
            );
        }

        if sql.contains("WHERE database = 'system' AND name = 'projections'") {
            let found = if mode == "ch248" { 0 } else { 1 };
            return (200, format!("{{\"found\":{found}}}\n"));
        }
        if sql.contains("SELECT create_table_query FROM system.tables") {
            let ddl = if sql.contains("LogItemV3Local") {
                "CREATE TABLE oneuptime.LogItemV3Local (x String, PROJECTION proj_severity_histogram (SELECT 1), PROJECTION proj_severity_histogram_v2 (SELECT 1)) ENGINE = MergeTree"
            } else if sql.contains("SpanItemV3Local") {
                "CREATE TABLE oneuptime.SpanItemV3Local (x String, PROJECTION proj_hist_by_minute (SELECT 1), PROJECTION proj_trace_by_id (SELECT 1)) ENGINE = MergeTree"
            } else {
                "CREATE TABLE oneuptime.ExceptionItemV3Local (x String, PROJECTION proj_exception_group (SELECT 1)) ENGINE = MergeTree"
            };
            return (200, format!("{}\n", json!({ "create_table_query": ddl })));
        }
        if sql.contains("FROM system.projections") {
            let rows = if sql.contains("LogItemV3Local") {
                "{\"name\":\"proj_severity_histogram\"}\n{\"name\":\"proj_severity_histogram_v2\"}\n"
            } else if sql.contains("SpanItemV3Local") {
                "{\"name\":\"proj_hist_by_minute\"}\n{\"name\":\"proj_hist_by_minute_v2\"}\n{\"name\":\"proj_trace_by_id\"}\n"
            } else {
                "{\"name\":\"proj_exception_group\"}\n"
            };
            return (200, rows.to_string());
        }
        if sql.contains("FROM system.merge_tree_settings") {
            return (200, "{\"found\":1}\n".to_string());
        }
        if sql.contains("FROM system.tables") {
            return (200, "{\"found\":1}\n".to_string());
        }
        if sql.contains("SELECT default_kind, default_expression FROM system.columns") {
            return match mode {
                "active" => (200, String::new()),
                "modify" | "error" => (
                    200,
                    "{\"default_kind\":\"DEFAULT\",\"default_expression\":\"''\"}\n".to_string(),
                ),
                "ch248" => {
                    let expr = if sql.contains("monitorStepId") {
                        "attributes['monitorStepId']"
                    } else if sql.contains("labelKeys") {
                        "mapKeys(labels)"
                    } else {
                        "mapKeys(attributes)"
                    };
                    (
                        200,
                        format!(
                            "{}\n",
                            json!({ "default_kind": "DEFAULT", "default_expression": expr })
                        ),
                    )
                }
                _ => (200, String::new()),
            };
        }
        if sql.contains("SELECT name, compression_codec AS codec FROM system.columns") {
            if mode == "ch248" {
                return (
                    200,
                    "{\"name\":\"createdAt\",\"codec\":\"CODEC(Delta(4), ZSTD(1))\"}\n".to_string(),
                );
            }
            return (
                200,
                "{\"name\":\"createdAt\",\"codec\":\"CODEC(NONE)\"}\n{\"name\":\"exceptionType\",\"codec\":\"\"}\n{\"name\":\"resourceType\",\"codec\":\"\"}\n{\"name\":\"exporterIp\",\"codec\":\"\"}\n{\"name\":\"podName\",\"codec\":\"\"}\n"
                    .to_string(),
            );
        }
        (200, String::new())
    }
}

#[tokio::test]
async fn clickhouse_18x_migrations_execute_active_fallback_and_error_paths() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
    let baseline = ClickHouseBaseline::embedded()?;
    let target = ClusterTarget::new("oneuptime", "oneuptime", None)?;

    // Missing ClickHouse handle returns an explicit error.
    let err = run_18x_data_migration("AddMonitorStepIdToMetricTable", &pool, None).await;
    assert!(err.is_err());

    // 1. Active mode (add missing columns, alter views/TTLs/indexes/projections/codecs).
    let mock_active = mock_ch::MockClickHouse::start(make_ch_18x_responder("active")).await?;
    let ctx_active = ClickHouseMigrationContext {
        client: &mock_active.client,
        baseline,
        target: &target,
    };
    for &name in CH_18X_MIGRATIONS {
        run_18x_data_migration(name, &pool, Some(ctx_active)).await?;
    }
    assert!(
        run_18x_data_migration("Unknown18xMigration", &pool, Some(ctx_active))
            .await
            .is_err()
    );
    let active_sqls = mock_active.statements();
    assert!(active_sqls
        .iter()
        .any(|s| s.contains("ADD COLUMN IF NOT EXISTS")));
    assert!(active_sqls
        .iter()
        .any(|s| s.contains("MODIFY QUERY SELECT")));
    assert!(active_sqls
        .iter()
        .any(|s| s.contains("DROP PROJECTION IF EXISTS proj_severity_histogram")));
    assert!(active_sqls
        .iter()
        .any(|s| s.contains("MODIFY SETTING lightweight_mutation_projection_mode = 'rebuild'")));
    assert!(active_sqls
        .iter()
        .any(|s| s.contains("MODIFY COLUMN `createdAt` CODEC(")));

    // 2. Modify-default mode + ClickHouse 24.8 fallback (no system.projections, missing replacement).
    for mode in ["modify", "ch248", "missing"] {
        let mock = mock_ch::MockClickHouse::start(make_ch_18x_responder(mode)).await?;
        let ctx = ClickHouseMigrationContext {
            client: &mock.client,
            baseline,
            target: &target,
        };
        for &name in CH_18X_MIGRATIONS {
            run_18x_data_migration(name, &pool, Some(ctx)).await?;
        }
        if mode == "modify" {
            assert!(mock
                .statements()
                .iter()
                .any(|s| s.contains("MODIFY COLUMN `monitorStepId` DEFAULT")));
        }
    }

    // 3. Error aggregation across every 18.x ClickHouse migration when ALTER fails.
    let mock_err = mock_ch::MockClickHouse::start(make_ch_18x_responder("error")).await?;
    let ctx_err = ClickHouseMigrationContext {
        client: &mock_err.client,
        baseline,
        target: &target,
    };
    for &name in CH_18X_MIGRATIONS {
        assert!(
            run_18x_data_migration(name, &pool, Some(ctx_err))
                .await
                .is_err(),
            "expected {name} to propagate ALTER failure"
        );
    }

    Ok(())
}

async fn seed_18x_core_entities(
    pool: &PgPool,
) -> Result<(Uuid, Uuid, Uuid, Uuid, Uuid), sqlx::Error> {
    let project_id = Uuid::new_v4();
    let user_a = Uuid::new_v4();
    let user_b = Uuid::new_v4();
    let user_c = Uuid::new_v4();
    let team_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Proj18x', 'proj-18x')"#,
    )
    .bind(project_id)
    .execute(pool)
    .await?;

    for (uid, email, slug) in [
        (user_a, "a18@example.com", "a18"),
        (user_b, "b18@example.com", "b18"),
        (user_c, "c18@example.com", "c18"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1, 1, $2, $3)"#,
        )
        .bind(uid)
        .bind(email)
        .bind(slug)
        .execute(pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Ops', 'ops-18x')"#,
    )
    .bind(team_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    for uid in [user_a, user_b, user_c] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(uid)
        .execute(pool)
        .await?;
    }

    Ok((project_id, user_a, user_b, user_c, team_id))
}

async fn seed_18x_hosts_and_dashboards(pool: &PgPool, project_id: Uuid) -> TestResult {
    let k8s_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier")
           VALUES ($1, 1, $2, 'K1', 'k1', 'k1-id')"#,
    )
    .bind(k8s_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "DockerHost" ("_id", "version", "projectId", "name", "slug", "hostIdentifier")
           VALUES ($1, 1, $2, 'D1', 'd1', 'same-docker-host')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "PodmanHost" ("_id", "version", "projectId", "name", "slug", "hostIdentifier")
           VALUES ($1, 1, $2, 'P1', 'p1', 'same-podman-host')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(pool)
    .await?;

    // 1. Kubernetes host -> archived (Kubernetes)
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "kubernetesClusterId")
           VALUES ($1, 1, $2, 'K8sNode', 'k8s-node', 'k8s-node-1', $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(k8s_id)
    .execute(pool)
    .await?;

    // 2. Docker same-name host -> archived (ContainerEngine)
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier")
           VALUES ($1, 1, $2, 'DockerMatch', 'docker-match', 'same-docker-host')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(pool)
    .await?;

    // 3. Podman same-name host -> archived (ContainerEngine)
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier")
           VALUES ($1, 1, $2, 'PodmanMatch', 'podman-match', 'same-podman-host')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(pool)
    .await?;

    // 4. App runtime host -> archived (Application)
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "runtimeName")
           VALUES ($1, 1, $2, 'AppHost', 'app-host', 'app-pod-1', 'nodejs')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(pool)
    .await?;

    // 5. Real host with readings + containerRuntime -> kept, containerRuntime cleared
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "cpuCores", "containerRuntime")
           VALUES ($1, 1, $2, 'RealHost', 'real-host', 'real-host-1', 8, 'docker')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(pool)
    .await?;

    // 6. Already archived host -> skipped
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "isArchived")
           VALUES ($1, 1, $2, 'ArchivedHost', 'archived-host', 'arch-1', true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(pool)
    .await?;

    // Dashboards for ScopeTemplateDashboardVariablesToTheirResources & GroupHostsDashboardChartsByHost
    for (template, older, _) in dashboards_of_older_releases()? {
        insert_dashboard(pool, project_id, template, &older, Utc::now()).await?;
    }

    Ok(())
}

/// A template, the dashboard that an older release made of it and the one that it makes now.
type OlderDashboard = (&'static str, Value, Value);

/// The dashboard that a release before variables had a Resource Type made of each template whose
/// variable has one, called as the template, and the one that the template makes now.
pub(super) fn dashboards_of_older_releases(
) -> Result<Vec<OlderDashboard>, Box<dyn std::error::Error + Send + Sync>> {
    let mut templates: Value = serde_json::from_str(include_str!(
        "../../../ou-model-hooks/src/dashboard_templates.json"
    ))?;
    let mut dashboards = Vec::new();
    for template in [
        "Kubernetes",
        "KubernetesCost",
        "Host",
        "DockerSwarm",
        "Proxmox",
        "VMware",
        "XcpNg",
        "OpenStack",
        "Ceph",
        "StorageArray",
    ] {
        let now = templates[template].take();
        let mut older = now.clone();
        let mut types = 0;
        for variable in older["variables"].as_array_mut().ok_or(template)? {
            let variable = variable.as_object_mut().ok_or(template)?;
            types += usize::from(variable.remove("resourceScope").is_some());
        }
        assert_eq!(types, 1, "{template}");
        for widget in older["components"].as_array_mut().ok_or(template)? {
            let query = widget.pointer_mut("/arguments/metricQueryConfig/metricQueryData");
            let keys = query.and_then(|query| query.get_mut("groupByAttributeKeys"));
            if let Some(keys) = keys.filter(|keys| **keys == json!(["resource.host.name"])) {
                *keys = json!(["host.name"]);
            }
        }
        dashboards.push((template, older, now));
    }
    Ok(dashboards)
}

async fn insert_dashboard(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    config: &Value,
    made_at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "Dashboard" ("_id", "version", "projectId", "name", "slug", "dashboardViewConfig", "createdAt")
           VALUES ($1, 1, $2, $3, $3, $4::jsonb, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(name)
    .bind(config)
    .bind(made_at)
    .execute(pool)
    .await?;
    Ok(())
}

async fn stored_dashboard(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
) -> Result<Value, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "dashboardViewConfig" FROM "Dashboard" WHERE "projectId" = $1 AND "name" = $2"#,
    )
    .bind(project_id)
    .bind(name)
    .fetch_one(pool)
    .await
}

async fn seed_18x_working_hours_and_simple(
    pool: &PgPool,
    project_id: Uuid,
    user_a: Uuid,
    user_b: Uuid,
    user_c: Uuid,
) -> Result<(Uuid, Uuid, Uuid, Uuid), Box<dyn std::error::Error + Send + Sync>> {
    let status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
           VALUES ($1, 1, $2, 'Up', 'up-18x', '#22c55e', 1)"#,
    )
    .bind(status_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    let tpl_id = Uuid::new_v4();
    let active_hours_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [
                                {
                                    "_type": "MonitorCriteriaInstance",
                                    "value": {
                                        "name": "Weekday",
                                        "activeHoursTimezone": "America/New_York",
                                        "activeHours": {
                                            "_type": "RestrictionTimes",
                                            "value": {
                                                "restrictionType": "Weekly",
                                                "weeklyRestrictionTimes": [{
                                                    "startDay": "Monday",
                                                    "startTime": { "_type": "DateTime", "value": "2026-01-07T14:00:00.000Z" },
                                                    "endDay": "Monday",
                                                    "endTime": { "_type": "DateTime", "value": "2026-01-07T22:00:00.000Z" }
                                                }]
                                            }
                                        }
                                    }
                                },
                                {
                                    "_type": "MonitorCriteriaInstance",
                                    "value": {
                                        "name": "ToCheck",
                                        "activeHoursTimezone": "America/New_York",
                                        "activeHours": {
                                            "_type": "RestrictionTimes",
                                            "value": {
                                                "restrictionType": "Weekly",
                                                "weeklyRestrictionTimes": [{
                                                    "startDay": "Monday",
                                                    "startTime": { "_type": "DateTime", "value": "2026-01-05T00:00:00.000Z" },
                                                    "endDay": "Monday",
                                                    "endTime": { "_type": "DateTime", "value": "2026-01-05T14:00:00.000Z" }
                                                }]
                                            }
                                        }
                                    }
                                }
                            ]
                        }
                    }
                }
            }]
        }
    });
    sqlx::query(
        r#"INSERT INTO "MonitorTemplate" ("_id", "version", "projectId", "templateName", "slug", "monitorType", "monitorSteps")
           VALUES ($1, 1, $2, 'Tpl18x', 'tpl-18x', 'Ping', $3::jsonb)"#,
    )
    .bind(tpl_id)
    .bind(project_id)
    .bind(&active_hours_steps)
    .execute(pool)
    .await?;

    let net_dev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname")
           VALUES ($1, 1, $2, 'Dev18', 'dev-18', '10.1.0.1')"#,
    )
    .bind(net_dev_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    let policy_alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkAlertPolicy" ("_id", "version", "projectId", "name", "monitorTemplateId")
           VALUES ($1, 1, $2, 'NetPol', $3)"#,
    )
    .bind(policy_alert_id)
    .bind(project_id)
    .bind(tpl_id)
    .execute(pool)
    .await?;

    let mon_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId", "monitorSteps",
               "autoProvisionedNetworkDeviceId", "createdFromMonitorTemplateId"
           ) VALUES ($1, 1, $2, 'Mon18', 'mon-18', 'Ping', $3, $4::jsonb, $5, $6)"#,
    )
    .bind(mon_id)
    .bind(project_id)
    .bind(status_id)
    .bind(&active_hours_steps)
    .bind(net_dev_id)
    .bind(tpl_id)
    .execute(pool)
    .await?;

    for rc in [
        "Monitoring is paused by scheduled maintenance (M1).",
        "Monitoring is paused by incident I1, declared by hand, and by scheduled maintenance (M1).",
        "Monitoring is paused by incident I2.",
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatusTimeline" (
                   "_id", "version", "projectId", "monitorId", "monitorStatusId",
                   "isMonitoringOff", "rootCause"
               ) VALUES ($1, 1, $2, $3, $4, true, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(mon_id)
        .bind(status_id)
        .bind(rc)
        .execute(pool)
        .await?;
    }

    // On-call policy + AlertOnCallRule (moved), IncidentOnCallRule (filled-in), AlertEpisodeOnCallRule (to-check)
    let oncall_policy_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Primary', 'primary-18x')"#,
    )
    .bind(oncall_policy_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    let moved_wh = json!({
        "_type": "RestrictionTimes",
        "value": {
            "restrictionType": "Weekly",
            "weeklyRestrictionTimes": [{
                "startDay": "Monday",
                "startTime": { "_type": "DateTime", "value": "2026-01-07T14:00:00.000Z" },
                "endDay": "Monday",
                "endTime": { "_type": "DateTime", "value": "2026-01-07T22:00:00.000Z" }
            }]
        }
    });
    let filled_wh = json!({
        "_type": "RestrictionTimes",
        "value": {
            "restrictionType": "Weekly",
            "weeklyRestrictionTimes": [{
                "startTime": "2026-01-05T09:00:00.000Z",
                "endTime": "2026-01-05T17:00:00.000Z"
            }]
        }
    });
    let to_check_wh = json!({
        "_type": "RestrictionTimes",
        "value": {
            "restrictionType": "Weekly",
            "weeklyRestrictionTimes": [{
                "startDay": "Monday",
                "startTime": { "_type": "DateTime", "value": "2026-01-05T00:00:00.000Z" },
                "endDay": "Monday",
                "endTime": { "_type": "DateTime", "value": "2026-01-05T14:00:00.000Z" }
            }]
        }
    });
    let alert_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertOnCallRule" ("_id", "version", "projectId", "name", "workingHours", "workingHoursTimezone")
           VALUES ($1, 1, $2, 'AlertRule', $3::jsonb, 'America/New_York')"#,
    )
    .bind(alert_rule_id)
    .bind(project_id)
    .bind(&moved_wh)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertOnCallRuleOnCallDutyPolicy" ("alertOnCallRuleId", "onCallDutyPolicyId")
           VALUES ($1, $2)"#,
    )
    .bind(alert_rule_id)
    .bind(oncall_policy_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentOnCallRule" ("_id", "version", "projectId", "name", "workingHours", "workingHoursTimezone")
           VALUES ($1, 1, $2, 'IncRule', $3::jsonb, 'UTC')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(&filled_wh)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertEpisodeOnCallRule" ("_id", "version", "projectId", "name", "workingHours", "workingHoursTimezone")
           VALUES ($1, 1, $2, 'EpRule', $3::jsonb, 'America/New_York')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(&to_check_wh)
    .execute(pool)
    .await?;

    // Scrub rules (postalCode + coordinates)
    let postal_re = r"(?:(?<![A-Za-z0-9])[A-Z]{1,2}[0-9][A-Z0-9]?[ ][0-9][A-BD-HJLNP-UW-Z]{2}(?![A-Za-z0-9]))|(?:(?<![A-Za-z0-9])[ABCEGHJ-NPRSTVXY][0-9][ABCEGHJ-NPRSTV-Z][ ]?[0-9][ABCEGHJ-NPRSTV-Z][0-9](?![A-Za-z0-9]))";
    let coord_re =
        r"(?<![0-9.-])-?[0-9]{1,2}\.[0-9]{4,10}[ ]?,[ ]?-?[0-9]{1,3}\.[0-9]{4,10}(?![0-9])";
    sqlx::query(
        r#"INSERT INTO "MetricPipelineRule" ("_id", "version", "projectId", "name", "ruleType", "addAttributeKey", "filters")
           VALUES ($1, 1, $2, 'PostalMetric', 'RedactAttribute', 'user.postal', $3::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!([{
        "checkOn": "Attribute",
        "attributeKey": "user.postal",
        "conditionType": "Matches Regex",
        "value": postal_re
    }]))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "LogScrubRule" ("_id", "version", "projectId", "name", "patternType", "customRegex")
           VALUES ($1, 1, $2, 'LogPostal', 'custom', $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(postal_re)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TraceScrubRule" ("_id", "version", "projectId", "name", "patternType", "customRegex")
           VALUES ($1, 1, $2, 'TraceCoord', 'custom', $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(coord_re)
    .execute(pool)
    .await?;

    // LLM Cost Budget + Service
    let svc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Svc18', 'svc-18')"#,
    )
    .bind(svc_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    let budget_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "LlmCostBudget" ("_id", "version", "projectId", "name", "dailyBudgetInUSD", "spendSource", "serviceId")
           VALUES ($1, 1, $2, 'ProviderBudget', 100.0, 'providers', $3)"#,
    )
    .bind(budget_id)
    .bind(project_id)
    .bind(svc_id)
    .execute(pool)
    .await?;

    // Shift reminder members: user_a migrates, user_b already has reminder, user_c muted before-shift
    for uid in [user_a, user_b, user_c] {
        sqlx::query(
            r#"INSERT INTO "UserNotificationSetting" ("_id", "version", "projectId", "userId", "eventType", "alertByEmail")
               VALUES ($1, 1, $2, $3, 'When user is next on-call roster', true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(uid)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "UserOnCallShiftReminder" ("_id", "version", "projectId", "userId", "minutesBeforeShift")
           VALUES ($1, 1, $2, $3, 60)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_b)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationSetting" ("_id", "version", "projectId", "userId", "eventType", "alertByEmail")
           VALUES ($1, 1, $2, $3, 'Before user''s on-call shift starts', false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_c)
    .execute(pool)
    .await?;

    // NetworkDeviceRole icon backfill
    for (key, name, slug) in [
        ("custom1", "Core Firewall", "core-fw"),
        ("wirelessAccessPoint", "Unifi Box", "unifi-box"),
        ("host", "Host", "host-role"),
    ] {
        sqlx::query(
            r#"INSERT INTO "NetworkDeviceRole" ("_id", "version", "projectId", "key", "name", "slug")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(key)
        .bind(name)
        .bind(slug)
        .execute(pool)
        .await?;
    }

    // InventoryItem + InventoryItemRelationship coarseLastSeenAt
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "InventoryItem" ("_id", "version", "projectId", "entityType", "entityKey", "source", "lastSeenAt")
           VALUES ($1, 1, $2, 'Host', 'host-1', 'discovered', $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(now)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "InventoryItemRelationship" ("_id", "version", "projectId", "fromEntityKey", "toEntityKey", "relationshipType", "source", "lastSeenAt")
           VALUES ($1, 1, $2, 'host-1', 'svc-1', 'hosts', 'discovered', $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(now)
    .execute(pool)
    .await?;

    // Custom certificate expiry across StatusPageDomain, DashboardDomain, FormDomain
    let cert_pem = rcgen::generate_simple_self_signed(vec!["cert.example.com".to_string()])?
        .cert
        .pem();
    let domain_id = Uuid::new_v4();
    let sp_id = Uuid::new_v4();
    let dash_id = Uuid::new_v4();
    let form_id = Uuid::new_v4();
    let sp_domain_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Domain" ("_id", "version", "projectId", "domain", "slug", "domainVerificationText")
           VALUES ($1, 1, $2, 'example.com', 'example-com', 'txt')"#,
    )
    .bind(domain_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'SP18', 'sp-18')"#,
    )
    .bind(sp_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Dashboard" ("_id", "version", "projectId", "name", "slug", "dashboardViewConfig")
           VALUES ($1, 1, $2, 'CertDash', 'cert-dash', '{}'::jsonb)"#,
    )
    .bind(dash_id)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Form" ("_id", "version", "projectId", "name", "shareKey")
           VALUES ($1, 1, $2, 'Form18', $3)"#,
    )
    .bind(form_id)
    .bind(project_id)
    .bind(Uuid::new_v4())
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageDomain" ("_id", "version", "projectId", "domainId", "statusPageId", "subdomain", "fullDomain", "cnameVerificationToken", "customCertificate")
           VALUES ($1, 1, $2, $3, $4, 'status', 'status.example.com', 'tok1', $5),
                  ($6, 1, $2, $3, $4, 'bad', 'bad.example.com', 'tok2', 'not-a-cert')"#,
    )
    .bind(sp_domain_id)
    .bind(project_id)
    .bind(domain_id)
    .bind(sp_id)
    .bind(&cert_pem)
    .bind(Uuid::new_v4())
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DashboardDomain" ("_id", "version", "projectId", "domainId", "dashboardId", "subdomain", "fullDomain", "cnameVerificationToken", "customCertificate")
           VALUES ($1, 1, $2, $3, $4, 'dash', 'dash.example.com', 'tok3', $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(domain_id)
    .bind(dash_id)
    .bind(&cert_pem)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "FormDomain" ("_id", "version", "projectId", "domainId", "formId", "subdomain", "fullDomain", "cnameVerificationToken", "customCertificate")
           VALUES ($1, 1, $2, $3, $4, 'form', 'form.example.com', 'tok4', $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(domain_id)
    .bind(form_id)
    .bind(&cert_pem)
    .execute(pool)
    .await?;

    Ok((mon_id, policy_alert_id, budget_id, sp_domain_id))
}

/// An earlier build of this server passed over every dashboard (#20430). A second run is for those
/// that were there then, and for none where the Node release had run the step.
#[tokio::test]
async fn dashboards_that_were_passed_over_get_their_resource_type_in_a_second_run() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
    let (project_id, ..) = seed_18x_core_entities(&pool).await?;
    let ran_at = Utc::now() - chrono::Duration::hours(1);
    let ran = r#"UPDATE "DataMigrations" SET "executedAt" = $1
                 WHERE "name" = 'ScopeTemplateDashboardVariablesToTheirResources'"#;
    let ran = sqlx::query(ran).bind(ran_at).execute(&pool).await?;
    assert_eq!(ran.rows_affected(), 1);
    let dashboards = dashboards_of_older_releases()?;
    for (template, older, _) in &dashboards {
        let (before, since) = (ran_at - chrono::Duration::days(1), Utc::now());
        insert_dashboard(&pool, project_id, template, older, before).await?;
        let name = format!("{template} since");
        insert_dashboard(&pool, project_id, &name, older, since).await?;
    }

    // Which releases migrated the database, and how many minutes after the step.
    for (releases, is_for_them) in [
        // The Node release ran it: before 18.5 it did not record its version.
        (vec![("18.8.0", 30)], false),
        (vec![("18.7.6", -1), ("18.8.0", 30)], false),
        (vec![("18.8.0", -1), ("18.8.1", 30)], true),
    ] {
        sqlx::query(r#"DELETE FROM "DataMigrations" WHERE "name" LIKE 'MigratedBy:%'"#)
            .execute(&pool)
            .await?;
        for (version, minutes) in &releases {
            sqlx::query(
                r#"INSERT INTO "DataMigrations" ("version", "name", "executed", "executedAt")
                   VALUES (1, $1, true, $2)"#,
            )
            .bind(format!("MigratedBy:1809357400000:{version}"))
            .bind(ran_at + chrono::Duration::minutes(*minutes))
            .execute(&pool)
            .await?;
        }
        scope_template_variables_passed_over(&pool).await?;
        for (template, older, now) in &dashboards {
            let mut expected = older.clone();
            if is_for_them {
                expected["variables"] = now["variables"].clone();
            }
            let stored = stored_dashboard(&pool, project_id, template).await?;
            assert_eq!(stored, expected, "{template} after {releases:?}");
            let since = format!("{template} since");
            let stored = stored_dashboard(&pool, project_id, &since).await?;
            assert_eq!(&stored, older, "{since} after {releases:?}");
        }
    }
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn postgres_18x_migrations_execute_end_to_end_and_idempotently() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
    let (project_id, user_a, user_b, user_c, _team) = seed_18x_core_entities(&pool).await?;
    seed_18x_hosts_and_dashboards(&pool, project_id).await?;
    let (mon_id, policy_alert_id, budget_id, sp_domain_id) =
        seed_18x_working_hours_and_simple(&pool, project_id, user_a, user_b, user_c).await?;

    let pg_18x = [
        "RecordWhatPausedMonitorsOnStatusTimelines",
        "ArchiveHostsRegisteredFromNonHostTelemetry",
        "ScopeTemplateDashboardVariablesToTheirResources",
        "GroupHostsDashboardChartsByHost",
        "ScrubRulesOfPostalCodesAndCoordinatesUseTheirPatternType",
        "RecordPoliciesMonitorsWereLetGoFrom",
        "MoveWorkingAndActiveHoursOntoTheirDays",
        "ClearServiceOnProviderLlmCostBudgets",
        "SwitchNextOnCallTo24HourShiftReminder",
        "AddIconsToNetworkDeviceRoles",
        "BackfillInventoryCoarseLastSeenAt",
        "AddCustomCertificateExpiresAt",
    ];
    let unreadable = UnreadableRows::beside(&pool).await?;
    for name in pg_18x {
        run_18x_data_migration(name, &pool, None).await?;
    }

    // Verify key outcomes across all 12 PG 18.x migrations.
    let paused_by: Vec<Option<String>> = sqlx::query_scalar(
        r#"SELECT "pausedBy" FROM "MonitorStatusTimeline" WHERE "monitorId" = $1 ORDER BY "pausedBy""#,
    )
    .bind(mon_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        paused_by,
        vec![
            Some("Incident".to_string()),
            Some("IncidentAndScheduledMaintenance".to_string()),
            Some("ScheduledMaintenance".to_string()),
        ]
    );

    let archived_hosts: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "Host" WHERE "projectId" = $1 AND "isArchived" = true"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(archived_hosts, 5); // 4 newly archived + 1 pre-archived
    let host_feeds: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*)::bigint FROM "HostFeed" WHERE "projectId" = $1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(host_feeds, 4);
    let real_rt: Option<String> = sqlx::query_scalar(
        r#"SELECT "containerRuntime" FROM "Host" WHERE "projectId" = $1 AND "slug" = 'real-host'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(real_rt, None);

    for (template, _, now) in dashboards_of_older_releases()? {
        let stored = stored_dashboard(&pool, project_id, template).await?;
        assert_eq!(stored, now, "{template}");
    }

    let released_policy: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "releasedFromNetworkAlertPolicyId" FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(mon_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(released_policy, Some(policy_alert_id));

    let policy_feeds: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "OnCallDutyPolicyFeed" WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(policy_feeds, 1);
    let mon_feeds: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*)::bigint FROM "MonitorFeed" WHERE "monitorId" = $1"#)
            .bind(mon_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(mon_feeds, 1);

    let budget_svc: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "serviceId" FROM "LlmCostBudget" WHERE "_id" = $1"#)
            .bind(budget_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(budget_svc, None);

    let user_a_reminder: Option<i32> = sqlx::query_scalar(
        r#"SELECT "minutesBeforeShift" FROM "UserOnCallShiftReminder" WHERE "projectId" = $1 AND "userId" = $2"#,
    )
    .bind(project_id)
    .bind(user_a)
    .fetch_optional(&pool)
    .await?;
    assert_eq!(user_a_reminder, Some(24 * 60));

    let icons: Vec<(String, Option<String>)> = sqlx::query(
        r#"SELECT "key", "topologyIcon" FROM "NetworkDeviceRole" WHERE "projectId" = $1 ORDER BY "key""#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?
    .into_iter()
    .map(|r| -> Result<(String, Option<String>), sqlx::Error> {
        Ok((r.try_get("key")?, r.try_get("topologyIcon")?))
    })
    .collect::<Result<_, _>>()?;
    assert_eq!(
        icons,
        vec![
            ("custom1".to_string(), Some("firewall".to_string())),
            ("host".to_string(), None),
            (
                "wirelessAccessPoint".to_string(),
                Some("wireless-access-point".to_string())
            ),
        ]
    );

    let sp_exp: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "customCertificateExpiresAt" FROM "StatusPageDomain" WHERE "_id" = $1"#,
    )
    .bind(sp_domain_id)
    .fetch_one(&pool)
    .await?;
    assert!(sp_exp.is_some());

    // Idempotent second pass across all 12 PG migrations.
    for name in pg_18x {
        run_18x_data_migration(name, &pool, None).await?;
    }
    assert_eq!(unreadable.lost(&pool).await?, Vec::<String>::new());

    Ok(())
}

#[tokio::test]
async fn postgres_18x_edge_cases_and_refusal_paths() -> TestResult {
    ou_testkit::trace_everything();
    // 1. Working hours pure edge cases: all 7 days, DST spring-forward, naive timestamps, Daily/Unreadable.
    for day in [
        DayOfWeek::Sunday,
        DayOfWeek::Monday,
        DayOfWeek::Tuesday,
        DayOfWeek::Wednesday,
        DayOfWeek::Thursday,
        DayOfWeek::Friday,
        DayOfWeek::Saturday,
    ] {
        let lower = day.as_str().to_lowercase();
        let raw = json!({
            "_type": "RestrictionTimes",
            "value": {
                "weeklyRestrictionTimes": [{
                    "startDay": lower,
                    "startTime": "2026-01-05 09:00:00",
                    "endDay": day.as_str(),
                    "endTime": "2026-01-05T17:00:00"
                }]
            }
        });
        let read = read_stored_hours(&raw, Some("UTC"));
        assert!(read.is_some());
        // A zone the API took in lower case is read as well.
        assert!(read_stored_hours(&raw, Some("europe/paris")).is_some());
        if let Some(r) = read {
            let _ = describe_windows(&r.repair, StoredWindowState::MovedOntoItsDays);
            let _ = describe_windows(&r.repair, StoredWindowState::DaysFilledIn);
        }
        let dt = Utc
            .with_ymd_and_hms(2026, 3, 7, 7, 30, 0)
            .single()
            .ok_or("invalid dt")?;
        let _ = can_fall_on_day_in_some_timezone(dt, day);
    }
    // DST spring-forward gap in America/New_York (2026-03-08 02:30 doesn't exist!).
    let pre_dst = Utc
        .with_ymd_and_hms(2026, 3, 7, 7, 30, 0)
        .single()
        .ok_or("invalid pre_dst")?;
    let ny: Tz = "America/New_York".parse()?;
    let moved_dst = move_onto_day(pre_dst, DayOfWeek::Sunday, ny);
    assert_ne!(moved_dst, pre_dst);

    // Non-weekly, empty timezone, invalid timezone, unreadable window, non-array weekly.
    assert!(read_stored_hours(&json!({}), Some("UTC")).is_none());
    assert!(read_stored_hours(
        &json!({"_type": "RestrictionTimes", "value": {"restrictionType": "Daily"}}),
        Some("UTC")
    )
    .is_none());
    assert!(read_stored_hours(
        &json!({"_type": "RestrictionTimes", "value": {"restrictionType": "Weekly", "weeklyRestrictionTimes": "bad"}}),
        Some("UTC")
    )
    .is_none());
    assert!(read_stored_hours(
        &json!({"_type": "RestrictionTimes", "value": {"restrictionType": "Weekly"}}),
        Some("")
    )
    .is_none());
    let unreadable = read_stored_hours(
        &json!({"_type": "RestrictionTimes", "value": {"restrictionType": "Weekly", "weeklyRestrictionTimes": [{"startDay": "Monday", "startTime": ""}]}}),
        Some("UTC"),
    );
    assert!(unreadable.is_some_and(|r| r.stored.is_none()));

    // 2. Dashboard repair edge cases: Text widget, non-object component, gaugeTitle/tableTitle/title.
    let mixed_dash = json!({
        "variables": [
            "not-an-obj",
            { "type": "Telemetry Attribute", "name": "host", "attributeKey": "resource.host.name", "resourceScope": "Host" },
            { "type": "Telemetry Attribute", "name": "host", "attributeKey": "resource.host.name" }
        ],
        "components": [
            "not-an-obj",
            { "componentType": "Text", "arguments": { "title": "Avg CPU" } },
            { "componentType": "Gauge", "arguments": { "gaugeTitle": "Avg CPU Utilization", "metricQueryConfig": { "metricQueryData": { "filterData": { "metricName": "system.cpu.utilization" } } } } }
        ]
    });
    assert!(repair_template_variable_scopes(&mixed_dash).is_some());
    assert!(repair_hosts_dashboard_charts(&json!({ "components": ["bad", { "componentType": "Text" }, { "componentType": "Chart", "arguments": {} }] })).is_none());

    // 3. Refusal triggers & retry-exhaustion error branches on live PG.
    let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
    let (project_id, user_a, user_b, user_c, _team) = seed_18x_core_entities(&pool).await?;
    seed_18x_hosts_and_dashboards(&pool, project_id).await?;
    let _ = seed_18x_working_hours_and_simple(&pool, project_id, user_a, user_b, user_c).await?;

    // Empty hostIdentifier row exercises early return in has_container_host_of_same_name.
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier")
           VALUES ($1, 1, $2, 'BlankHost', 'blank-host', '   ')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Refuse UPDATE/INSERT on tables whose migrations log & continue!
    for (table, op, migration) in [
        (
            "MonitorStatusTimeline",
            "UPDATE",
            "RecordWhatPausedMonitorsOnStatusTimelines",
        ),
        (
            "HostFeed",
            "INSERT",
            "ArchiveHostsRegisteredFromNonHostTelemetry",
        ),
        (
            "Dashboard",
            "UPDATE",
            "ScopeTemplateDashboardVariablesToTheirResources",
        ),
        ("Dashboard", "UPDATE", "GroupHostsDashboardChartsByHost"),
        (
            "MetricPipelineRule",
            "UPDATE",
            "ScrubRulesOfPostalCodesAndCoordinatesUseTheirPatternType",
        ),
        (
            "NetworkDeviceRole",
            "UPDATE",
            "AddIconsToNetworkDeviceRoles",
        ),
        (
            "StatusPageDomain",
            "UPDATE",
            "AddCustomCertificateExpiresAt",
        ),
        (
            "OnCallDutyPolicyFeed",
            "INSERT",
            "MoveWorkingAndActiveHoursOntoTheirDays",
        ),
        (
            "UserOnCallShiftReminder",
            "INSERT",
            "SwitchNextOnCallTo24HourShiftReminder",
        ),
    ] {
        refuse(&pool, table, op).await?;
        run_18x_data_migration(migration, &pool, None).await?;
        allow(&pool, table, op).await?;
    }
    // Host UPDATE failure also logged & continued.
    refuse(&pool, "Host", "UPDATE").await?;
    run_18x_data_migration("ArchiveHostsRegisteredFromNonHostTelemetry", &pool, None).await?;
    allow(&pool, "Host", "UPDATE").await?;

    // InventoryItem UPDATE failure retries 3 attempts and returns Err!
    refuse(&pool, "InventoryItem", "UPDATE").await?;
    assert!(
        run_18x_data_migration("BackfillInventoryCoarseLastSeenAt", &pool, None)
            .await
            .is_err()
    );
    allow(&pool, "InventoryItem", "UPDATE").await?;

    // MonitorFeed INSERT refusal + MonitorTemplate DaysFilledIn branch in MoveWorkingAndActiveHoursOntoTheirDays!
    sqlx::query(
        r#"INSERT INTO "MonitorTemplate" ("_id", "version", "projectId", "templateName", "slug", "monitorType", "monitorSteps")
           VALUES ($1, 1, $2, 'FillTpl18', 'fill-tpl-18', 'Ping', $3::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{
            "_type": "MonitorStep",
            "value": { "monitorCriteria": { "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [{
                "_type": "MonitorCriteriaInstance",
                "value": {
                    "name": "FillOnly",
                    "activeHoursTimezone": "UTC",
                    "activeHours": { "_type": "RestrictionTimes", "value": { "restrictionType": "Weekly", "weeklyRestrictionTimes": [{ "startTime": "2026-01-05T09:00:00.000Z", "endTime": "2026-01-05T17:00:00.000Z" }] } }
                }
            }] } } }
        }] }
    }))
    .execute(&pool)
    .await?;
    refuse(&pool, "MonitorFeed", "INSERT").await?;
    run_18x_data_migration("MoveWorkingAndActiveHoursOntoTheirDays", &pool, None).await?;
    allow(&pool, "MonitorFeed", "INSERT").await?;

    // Cover parse_projection_names_from_definition edge cases (escaped quotes, doubled backticks, non-ident).
    let tricky_ddl = r#"CREATE TABLE t (a String DEFAULT 'it''s \'ok\'', "PROJECTION fake (1)", PROJECTION `my``proj` (SELECT 1), PROJECTION 123bad (SELECT 1))"#;
    assert_eq!(
        parse_projection_names_from_definition(tricky_ddl),
        vec!["my`proj"]
    );

    // 4. Exercise data_migrations::run_data_migrations dispatching pre-17, 17.x, and 18.x!
    sqlx::query(
        r#"DELETE FROM "DataMigrations"
           WHERE "name" IN (
               'AddInstanceIdToGlobalConfig',
               'RequireTokenToAcknowledgeOnCallPages',
               'ClearServiceOnProviderLlmCostBudgets'
           )"#,
    )
    .execute(&pool)
    .await?;
    let report = run_pending(&pool).await?;
    assert!(report
        .ran
        .iter()
        .any(|n| n == "AddInstanceIdToGlobalConfig"));
    assert!(report
        .ran
        .iter()
        .any(|n| n == "RequireTokenToAcknowledgeOnCallPages"));
    assert!(report
        .ran
        .iter()
        .any(|n| n == "ClearServiceOnProviderLlmCostBudgets"));

    Ok(())
}

/// Runs the data migrations the database has not recorded, as an upgrade does.
async fn run_pending(pool: &PgPool) -> Result<DataMigrationReport, String> {
    let messaging = serde_json::Map::new();
    let capacity = CapacitySeed::default();
    let step = DataMigrationStep {
        version: "18.8.0",
        schema_migrations: &["Init1717605043663"],
        global_config: GlobalConfigUpdate {
            messaging: Ok(&messaging),
            capacity: &capacity,
        },
        encryption_secret: "sec",
        clickhouse: None,
        domain_runner: None,
        without_clickhouse: false,
        lock_wait: Duration::from_secs(5),
    };
    run_data_migrations(pool, &RunRecorder::begin_job("18.8.0"), &step).await
}

/// Certificates uploaded while this server kept no end date with them get theirs at the next
/// upgrade, though what reads the dates ran when the database came from Node (#17012).
#[tokio::test]
async fn an_upgrade_reads_when_the_certificates_uploaded_on_this_server_end() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
    let upgrade = async || {
        let (upgrade, reads) = (
            "ReadUploadedCertificateEndDatesAgain",
            "AddCustomCertificateExpiresAt",
        );
        leaves_as_run(&pool, upgrade, reads).await
    };
    // Without a certificate to read, it has run and is left at that.
    assert!(upgrade().await?);

    let (project_id, user_a, user_b, user_c, _team) = seed_18x_core_entities(&pool).await?;
    seed_18x_working_hours_and_simple(&pool, project_id, user_a, user_b, user_c).await?;
    assert!(!upgrade().await?);
    run_pending(&pool).await?;
    let read: Vec<(String, bool)> = sqlx::query_as(
        r#"SELECT "fullDomain", "customCertificateExpiresAt" > NOW() FROM (
               SELECT "fullDomain", "customCertificateExpiresAt" FROM "StatusPageDomain"
               UNION ALL SELECT "fullDomain", "customCertificateExpiresAt" FROM "DashboardDomain"
               UNION ALL SELECT "fullDomain", "customCertificateExpiresAt" FROM "FormDomain"
           ) d WHERE "customCertificateExpiresAt" IS NOT NULL ORDER BY "fullDomain""#,
    )
    .fetch_all(&pool)
    .await?;
    let domains = ["dash.example.com", "form.example.com", "status.example.com"];
    assert_eq!(read, domains.map(|domain| (domain.to_string(), true)));
    Ok(())
}

/// Monitors that this server saved without the id of the cluster they watch, or with that of
/// another one than they name, are tied to theirs at the next upgrade (#17367).
#[tokio::test]
async fn an_upgrade_ties_the_monitors_saved_on_this_server_to_what_they_watch() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" ("version", "name", "slug") VALUES (1, 'Acme', 'acme')
           RETURNING "_id""#,
    )
    .fetch_one(&pool)
    .await?;
    let clusters: Vec<Uuid> = sqlx::query_scalar(
        r#"INSERT INTO "ProxmoxCluster" ("version", "projectId", "name", "slug")
           SELECT 1, $1, name, name FROM unnest(ARRAY['prod-eu', 'staging']) AS name
           RETURNING "_id""#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    let [prod, staging] = clusters[..] else {
        return Err("not two clusters".into());
    };
    let steps = [
        // Saved here, by a client that writes the name in capitals.
        (json!({"clusterIdentifier": "PROD-EU"}), json!(prod)),
        // Moved here, which left the id as it was.
        (
            json!({"clusterIdentifier": "staging", "resourceId": prod}),
            json!(staging),
        ),
        // Saved on Node.js, and the cluster was renamed since.
        (
            json!({"clusterIdentifier": "prod", "resourceId": prod}),
            json!(prod),
        ),
        // Set to all clusters here.
        (
            json!({"clusterIdentifier": "", "resourceId": prod}),
            Value::Null,
        ),
        (
            json!({"clusterIdentifier": "nowhere", "resourceId": Uuid::nil()}),
            Value::Null,
        ),
    ];
    let saved: Vec<Value> = steps
        .iter()
        .map(|(settings, _)| json!({"_type": "MonitorStep", "value": {"proxmoxMonitor": settings}}))
        .collect();
    let monitor: Uuid = sqlx::query_scalar(
        r#"WITH status AS (
               INSERT INTO "MonitorStatus" ("version", "projectId", "name", "slug", "color", "priority")
               VALUES (1, $1, 'Up', 'up', '#22c55e', 1) RETURNING "_id"
           )
           INSERT INTO "Monitor" ("version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps")
           SELECT 1, $1, 'Rack 1', 'rack-1', 'Proxmox', "_id", $2 FROM status RETURNING "_id""#,
    )
    .bind(project)
    .bind(json!({"_type": "MonitorSteps", "value": {"monitorStepsInstanceArray": saved}}))
    .fetch_one(&pool)
    .await?;

    let (upgrade, ties) = (
        "BindInfrastructureMonitorStepsAgain",
        "BindInfrastructureMonitorSteps",
    );
    // A database that comes from Node.js has no job queue yet, and holds the ids that Node.js kept.
    sqlx::query(r#"DROP TABLE "ou_jobs""#)
        .execute(&pool)
        .await?;
    assert!(leaves_as_run(&pool, upgrade, ties).await?);
    sqlx::query(r#"CREATE TABLE "ou_jobs" ()"#)
        .execute(&pool)
        .await?;
    assert!(!leaves_as_run(&pool, upgrade, ties).await?);
    run_pending(&pool).await?;
    let stored: Value =
        sqlx::query_scalar(r#"SELECT "monitorSteps" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(monitor)
            .fetch_one(&pool)
            .await?;
    for (index, (settings, watched)) in steps.iter().enumerate() {
        let step = &stored["value"]["monitorStepsInstanceArray"][index]["value"]["proxmoxMonitor"];
        assert_eq!(&step["resourceId"], watched, "{settings}");
        assert_eq!(step["clusterIdentifier"], settings["clusterIdentifier"]);
    }
    Ok(())
}

/// Applies the schema migration `upgrade`, and says whether it leaves the data migration
/// `data_migration` as one that has run.
async fn leaves_as_run(
    pool: &PgPool,
    upgrade: &str,
    data_migration: &str,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
    let upgrade = ou_db_pg::rust_schema_migrations()
        .into_iter()
        .find(|migration| migration.name == upgrade)
        .ok_or("the migration is not registered")?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(upgrade.sql.as_str()))
        .execute(pool)
        .await?;
    let has_run = r#"SELECT EXISTS (SELECT 1 FROM "DataMigrations" WHERE "name" = $1)"#;
    let has_run = sqlx::query_scalar(has_run).bind(data_migration);
    Ok(has_run.fetch_one(pool).await?)
}
