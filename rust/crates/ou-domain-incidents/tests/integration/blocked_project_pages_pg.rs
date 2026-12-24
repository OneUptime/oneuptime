//! Somebody is on call in a project that an admin of the server blocked (#17186): no page leaves
//! the server on any of their methods, and the line of each in the on-call log says why.

use axum::extract::Request;
use axum::{Json, Router};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::policy_runs::user_on_call_pending::USER_ON_CALL_EXECUTE_PENDING;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// A server whose license covers every Enterprise feature.
#[derive(Debug)]
pub(crate) struct EveryFeature;

impl EnterpriseFeatures for EveryFeature {
    fn is_feature_active(&self, _feature: &str) -> bool {
        true
    }
}

/// Writes a row of `table`, and answers its id.
pub async fn written(pool: &PgPool, table: &str, mut row: Value) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    row["_id"] = json!(id);
    row["version"] = json!(1);
    let columns: Vec<String> = row
        .as_object()
        .into_iter()
        .flat_map(|row| row.keys())
        .map(|column| format!("\"{column}\""))
        .collect();
    let columns = columns.join(", ");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ({columns})
           SELECT {columns} FROM jsonb_populate_record(NULL::"{table}", $1)"#
    )))
    .bind(row)
    .execute(pool)
    .await?;
    Ok(id)
}

/// The push relay, a person's webhook and a custom channel, and the path of each request they
/// got.
async fn outside() -> TestResult<(String, Arc<Mutex<Vec<String>>>)> {
    let requests: Arc<Mutex<Vec<String>>> = Arc::default();
    let seen = Arc::clone(&requests);
    let routes = Router::new().fallback(move |request: Request| {
        seen.lock().push(request.uri().path().to_string());
        async { Json(json!({ "data": [{ "status": "ok", "id": "ticket-1" }] })) }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, routes).await;
    });
    Ok((address, requests))
}

/// Pages Ada for an incident on her phone, her webhook and the server's custom channel, as the
/// worker does: the lines of the on-call log.
async fn page_ada(
    pool: &PgPool,
    address: &str,
    is_blocked: bool,
) -> TestResult<Vec<(String, String)>> {
    let slug = Uuid::new_v4().simple().to_string();
    let project = written(
        pool,
        "Project",
        json!({ "name": "Acme", "slug": slug, "isBlocked": is_blocked }),
    )
    .await?;
    let ada = written(
        pool,
        "User",
        json!({ "name": "Ada", "email": format!("{slug}@example.com"), "slug": slug }),
    )
    .await?;
    let team = written(
        pool,
        "Team",
        json!({ "projectId": project, "name": "Members", "slug": slug }),
    )
    .await?;
    written(
        pool,
        "TeamMember",
        json!({ "projectId": project, "teamId": team, "userId": ada, "hasAcceptedInvitation": true }),
    )
    .await?;
    let state = written(
        pool,
        "IncidentState",
        json!({ "projectId": project, "name": "Identified", "slug": slug, "color": "#dc2626", "order": 1, "isCreatedState": true }),
    )
    .await?;
    let severity = written(
        pool,
        "IncidentSeverity",
        json!({ "projectId": project, "name": "Critical", "slug": slug, "color": "#dc2626", "order": 1 }),
    )
    .await?;
    let incident = written(
        pool,
        "Incident",
        json!({
            "projectId": project, "title": "The API is down", "slug": slug,
            "currentIncidentStateId": state, "incidentSeverityId": severity,
        }),
    )
    .await?;
    let phone = written(
        pool,
        "UserPush",
        json!({
            "projectId": project, "userId": ada, "deviceToken": "ExponentPushToken[phone]",
            "deviceType": "iOS", "deviceName": "Phone", "isVerified": true,
        }),
    )
    .await?;
    let webhook = written(
        pool,
        "UserWebhook",
        json!({
            "projectId": project, "userId": ada, "name": "Bridge",
            "webhookUrl": format!("{address}/webhook"),
        }),
    )
    .await?;
    let channel = written(
        pool,
        "CustomNotificationChannel",
        json!({
            "name": "Pager bridge", "transport": "http", "secret": "channel-secret",
            "webhookUrl": format!("{address}/channel"), "isEnabled": true, "mqttRetain": false,
        }),
    )
    .await?;
    for (column, method) in [
        ("userPushId", phone),
        ("userWebhookId", webhook),
        ("customNotificationChannelId", channel),
    ] {
        let mut rule = json!({
            "projectId": project, "userId": ada, "incidentSeverityId": severity,
            "ruleType": "When incident on-call policy is executed", "notifyAfterMinutes": 0,
        });
        rule[column] = json!(method);
        written(pool, "UserNotificationRule", rule).await?;
    }
    let event = "Incident Created";
    let run = written(
        pool,
        "OnCallDutyPolicyExecutionLog",
        json!({
            "projectId": project, "triggeredByIncidentId": incident, "status": "Executing",
            "statusMessage": "Started", "userNotificationEventType": event,
        }),
    )
    .await?;
    let step = written(
        pool,
        "OnCallDutyPolicyExecutionLogTimeline",
        json!({
            "projectId": project, "onCallDutyPolicyExecutionLogId": run, "status": "Executing",
            "statusMessage": "Paging", "userNotificationEventType": event,
        }),
    )
    .await?;
    written(
        pool,
        "UserOnCallLog",
        json!({
            "projectId": project, "userId": ada, "triggeredByIncidentId": incident,
            "onCallDutyPolicyExecutionLogId": run, "onCallDutyPolicyExecutionLogTimelineId": step,
            "status": "Executing", "statusMessage": "Waiting", "userNotificationEventType": event,
        }),
    )
    .await?;

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let relay = format!("{address}/push");
    let deps = ExecutorDeps::new(pool.clone(), service, Arc::new(LocalCacheBackend::new(64)))
        .with_env(EnvSource::from_pairs([
            ("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1"),
            ("PUSH_NOTIFICATION_RELAY_URL", relay.as_str()),
        ]))
        .with_enterprise_features(Arc::new(EveryFeature));
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_domain_incidents::policy_runs::register_executors(&mut registry, &deps);
    let job = USER_ON_CALL_EXECUTE_PENDING;
    let spec = find_job_spec(job, false).ok_or("the catalog has the job")?;
    let context = WorkerJobContext::new(job, spec.queue, json!({}), JobDeadline::none());
    registry.resolve(spec).execute(spec, &context).await?;
    on_their_way::finish().await;

    Ok(sqlx::query_as(
        r#"SELECT "status", "statusMessage" FROM "UserOnCallLogTimeline"
           WHERE "projectId" = $1 ORDER BY "statusMessage""#,
    )
    .bind(project)
    .fetch_all(pool)
    .await?)
}

#[tokio::test]
async fn no_page_of_a_blocked_project_leaves_the_server_and_the_log_says_so() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (address, requests) = outside().await?;

    let lines = page_ada(&pool, &address, false).await?;
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert!(
        lines.iter().all(|(status, _)| status == "Sent"),
        "{lines:?}"
    );
    let mut paths = std::mem::take(&mut *requests.lock());
    paths.sort();
    assert_eq!(paths, ["/channel", "/push", "/webhook"]);

    let lines = page_ada(&pool, &address, true).await?;
    let expected = ["Custom Channel", "Push notification", "Webhook"].map(|kind| {
        (
            "Error".to_string(),
            format!("{kind} not sent: This project has been blocked. Please contact your administrator."),
        )
    });
    assert_eq!(lines, expected);
    let paths = requests.lock().clone();
    assert!(paths.is_empty(), "{paths:?}");
    Ok(())
}

/// Push is turned off for the whole server (#17958): only the push of the page is not sent, and
/// its line says why. Turned on again, the next page is pushed.
#[tokio::test]
async fn no_page_is_pushed_while_push_is_turned_off_and_the_log_says_so() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (address, requests) = outside().await?;
    let turn_push_off = |is_off: bool| {
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "version", "disablePushNotifications")
               VALUES ($1, 1, $2)
               ON CONFLICT ("_id") DO UPDATE SET "disablePushNotifications" = $2"#,
        )
        .bind(Uuid::nil())
        .bind(is_off)
        .execute(&pool)
    };
    let left = || {
        let mut paths = std::mem::take(&mut *requests.lock());
        paths.sort();
        paths
    };

    turn_push_off(true).await?;
    let lines = page_ada(&pool, &address, false).await?;
    assert_eq!(lines.len(), 3, "{lines:?}");
    let not_sent: Vec<_> = lines
        .iter()
        .filter(|(status, _)| status != "Sent")
        .collect();
    let why = "Push notification not sent: Push notifications are turned off on this server. Your administrator can turn them on in the Admin Dashboard, under Settings > Push Notifications.";
    assert_eq!(not_sent, [&("Error".to_string(), why.to_string())]);
    assert_eq!(left(), ["/channel", "/webhook"]);

    turn_push_off(false).await?;
    page_ada(&pool, &address, false).await?;
    assert_eq!(left(), ["/channel", "/push", "/webhook"]);
    Ok(())
}
