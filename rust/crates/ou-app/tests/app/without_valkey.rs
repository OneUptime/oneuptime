//! A whole server without Valkey, as everybody runs it who has one machine: what it told a sender
//! it received is not in its memory alone.

use std::time::{Duration, Instant};

use axum::http::StatusCode;
use ou_app::features::Composition;
use ou_db_ch::testing::fresh_clickhouse_tables;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{composition, on_a_stack_of_its_own, post_json, Services, TestResult, LIMIT};

const ENCRYPTION_SECRET: &str = concat!("without-valkey-", "encryption-0123456789");
const CLUSTER_KEY: &str = concat!("without-valkey-", "cluster-0123456789");

/// A project with two Incoming Request monitors, which open an incident when a request says that
/// something is down: the key of each.
async fn monitors(pool: &PgPool) -> TestResult<[String; 2]> {
    let [project, offline, severity] = [(); 3].map(|()| Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ('{project}', 1, 'Shop', 'shop-{project}');
           INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState")
           VALUES (gen_random_uuid(), 1, '{project}', 'Operational', 'operational-{project}', '#22c55e', 1, TRUE, FALSE),
                  ('{offline}', 1, '{project}', 'Offline', 'offline-{project}', '#ef4444', 2, FALSE, TRUE);
           INSERT INTO "IncidentState" ("version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
           VALUES (1, '{project}', 'Identified', 'identified-{project}', '#ef4444', 1, TRUE, FALSE, FALSE),
                  (1, '{project}', 'Resolved', 'resolved-{project}', '#22c55e', 2, FALSE, FALSE, TRUE);
           INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ('{severity}', 1, '{project}', 'Critical', 'critical-{project}', '#ef4444', 1);"#,
    )))
    .execute(pool)
    .await?;
    let steps = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{
            "_type": "MonitorStep",
            "value": { "id": "step", "monitorCriteria": {
                "_type": "MonitorCriteria",
                "value": { "monitorCriteriaInstanceArray": [{
                    "_type": "MonitorCriteriaInstance",
                    "value": {
                        "id": "down",
                        "name": "Down",
                        "filterCondition": "All",
                        "filters": [
                            { "checkOn": "Request Body", "filterType": "Contains", "value": "down" },
                        ],
                        "changeMonitorStatus": true,
                        "monitorStatusId": offline,
                        "createIncidents": true,
                        "incidents": [{
                            "id": "opened",
                            "title": "{{requestBody.host}} is down",
                            "description": "",
                            "incidentSeverityId": severity,
                        }],
                    },
                }] },
            } },
        }] },
    });
    let keys = [(); 2].map(|()| Uuid::new_v4().to_string());
    for key in &keys {
        sqlx::query(
            r#"INSERT INTO "Monitor" ("version", "projectId", "name", "slug", "monitorType", "monitorSteps",
                   "incomingRequestSecretKey", "incomingRequestSecretKeyHash", "currentMonitorStatusId")
               SELECT 1, $1, 'Alerts', $3, 'Incoming Request', $2, $3, $4, "_id"
               FROM "MonitorStatus" WHERE "projectId" = $1 AND "isOperationalState""#,
        )
        .bind(project)
        .bind(&steps)
        .bind(ou_crypto::encrypt(key, ENCRYPTION_SECRET))
        .bind(ou_crypto::legacy_hash_bare(key, ENCRYPTION_SECRET))
        .execute(pool)
        .await?;
    }
    Ok(keys)
}

/// A server of `role` on the test's datastores, all but the Valkey.
async fn server(services: &Services, clickhouse: &str, role: &str) -> TestResult<Composition> {
    let settings = [
        ("APP_ROLE", role),
        ("CLICKHOUSE_DATABASE", clickhouse),
        ("ENCRYPTION_SECRET", ENCRYPTION_SECRET),
        ("ONEUPTIME_SECRET", CLUSTER_KEY),
        ("VALKEY_HOST", ""),
    ];
    let server = composition(services, &settings).await?;
    assert!(server.datastores.cache.is_none());
    Ok(server)
}

/// Two alerts are answered with 200, the second while the server stops already. The next server
/// judges each of them once (#17510).
#[test]
fn an_alert_answered_with_200_is_judged_by_the_server_that_starts_next() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let Some((clickhouse, _)) = fresh_clickhouse_tables(&["MonitorLogV4"]).await? else {
            return Ok(());
        };
        let clickhouse = clickhouse.database();
        let pool = services.db.connect().await?;
        let keys = monitors(&pool).await?;

        // It takes requests and works on none of them, so both wait as it ends.
        let first = server(&services, clickhouse, "ingest").await?;
        let (routes, _) = first.mount().await?;
        for (key, host) in keys.iter().zip(["web-1", "web-2"]) {
            let alert = json!({ "host": host, "status": "down" });
            let uri = format!("/incoming-request/{key}");
            let answer = post_json(&routes, &uri, &alert, &[]).await?;
            assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
            first.gate.begin_shutdown();
        }
        first.drain_background_tasks(Duration::from_secs(5)).await;
        drop(first);

        let second = server(&services, clickhouse, "all").await?;
        let _routes = second.mount().await?;
        let started = Instant::now();
        loop {
            let (titles, waiting): (Vec<String>, i64) = sqlx::query_as(
                r#"SELECT ARRAY(SELECT "title"::text FROM "Incident" ORDER BY "title"),
                          (SELECT COUNT(*) FROM "ou_jobs"
                           WHERE "status" IN ('queued', 'running') AND "queue" = 'MonitorIngest')"#,
            )
            .fetch_one(&pool)
            .await?;
            if waiting == 0 && titles.len() >= 2 {
                assert_eq!(titles, ["web-1 is down", "web-2 is down"]);
                break;
            }
            assert!(started.elapsed() < LIMIT, "{titles:?}, {waiting} jobs wait");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        second.gate.begin_shutdown();
        second.drain_background_tasks(Duration::from_secs(5)).await;
        pool.close().await;
        Ok(())
    })
}
