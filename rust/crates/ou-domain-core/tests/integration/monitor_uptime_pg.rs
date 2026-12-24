//! The uptime of monitors and of monitor groups over HTTP, from the history PostgreSQL keeps.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState};
use ou_security::ManualClock;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// `now` in these tests: 2026-12-20T12:00:00Z.
const NOW_MS: u64 = 1_797_768_000_000;

const HOUR: f64 = 3_600.0;

const OPERATIONAL: Uuid = Uuid::from_u128(0x0a);
const DEGRADED: Uuid = Uuid::from_u128(0x0b);
const OFFLINE: Uuid = Uuid::from_u128(0x0c);

/// A project of a server whose upgrades are done, and its owner's session.
struct Project {
    pool: PgPool,
    app: Router,
    session: String,
    id: Uuid,
}

impl Project {
    async fn new(pool: PgPool) -> Res<Self> {
        let (id, owner) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Shop', 'shop', 1)"#,
        )
        .bind(id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority",
               "isOperationalState", "isOfflineState", "version")
               VALUES ($2, $1, 'Operational', 'operational', '#2ab57d', 1, true, false, 1),
                      ($3, $1, 'Degraded', 'degraded', '#ffbf53', 2, false, false, 1),
                      ($4, $1, 'Offline', 'offline', '#fd625e', 3, false, true, 1)"#,
        )
        .bind(id)
        .bind(OPERATIONAL)
        .bind(DEGRADED)
        .bind(OFFLINE)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "DataMigrations" ("name", "executed", "executedAt", "version")
               VALUES ('BackfillMonitorFirstMeasuredAtForUptimeHistory', true, now(), 1)"#,
        )
        .execute(&pool)
        .await?;

        let resolver = Arc::new(InMemoryAuthResolver::new("monitor-uptime-secret"));
        resolver.add_project(ProjectAuthState {
            project_id: id.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        resolver.set_user_global_permissions(
            owner.to_string(),
            UserGlobalAccessPermission {
                project_ids: vec![id.to_string()],
                global_permissions: vec!["User".to_string()],
            },
        );
        resolver.set_user_tenant_permissions(
            owner.to_string(),
            id.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: vec![UserPermission::allow("ProjectOwner")],
            },
            Vec::new(),
        );
        let session = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: owner.to_string(),
            is_master_admin: false,
            session_id: None,
            exp: None,
        })?;
        let mut state = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            resolver,
            Arc::new(PgCoreStore::new(pool.clone())),
        );
        state.set_clock(Arc::new(ManualClock::new(NOW_MS)));
        Ok(Self {
            app: build_router(Arc::new(state)),
            pool,
            session,
            id,
        })
    }

    /// A monitor whose first check was `first_check` hours before now, with its `history`: how
    /// many hours before now it went into each status, none for the time its monitoring was off.
    async fn monitor(
        &self,
        monitor_type: &str,
        first_check: Option<f64>,
        history: &[(f64, Option<Uuid>)],
    ) -> Res<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId", "firstMeasuredAt", "version")
               VALUES ($1, $2, $1::text, $1::text, $3, $4, to_timestamp($5 - $6 * 3600), 1)"#,
        )
        .bind(id)
        .bind(self.id)
        .bind(monitor_type)
        .bind(OPERATIONAL)
        .bind(NOW_MS as f64 / 1_000.0)
        .bind(first_check)
        .execute(&self.pool)
        .await?;
        for (event, (since, status)) in history.iter().enumerate() {
            sqlx::query(
                r#"INSERT INTO "MonitorStatusTimeline" ("projectId", "monitorId", "monitorStatusId",
                   "isMonitoringOff", "startsAt", "endsAt", "version")
                   VALUES ($1, $2, $3, $4, to_timestamp($5 - $6 * 3600), to_timestamp($5 - $7 * 3600), 1)"#,
            )
            .bind(self.id)
            .bind(id)
            .bind(status.unwrap_or(OFFLINE))
            .bind(status.is_none())
            .bind(NOW_MS as f64 / 1_000.0)
            .bind(since)
            .bind(history.get(event + 1).map(|(until, _)| *until))
            .execute(&self.pool)
            .await?;
        }
        Ok(id)
    }

    async fn group(&self, monitors: &[Uuid]) -> Res<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "MonitorGroup" ("_id", "projectId", "name", "slug", "version")
               VALUES ($1, $2, $1::text, $1::text, 1)"#,
        )
        .bind(id)
        .bind(self.id)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "MonitorGroupResource" ("projectId", "monitorGroupId", "monitorId", "version")
               SELECT $1, $2, monitor, 1 FROM UNNEST($3::uuid[]) AS monitor"#,
        )
        .bind(self.id)
        .bind(id)
        .bind(monitors)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn ask(&self, method: Method, uri: &str) -> Res<Value> {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("cookie", format!("user-token={}", self.session))
            .header(HEADER_PROJECT_ID, self.id.to_string())
            .body(Body::empty())?;
        let answer = self.app.clone().oneshot(request).await?;
        let status = answer.status();
        let body = answer.into_body().collect().await?.to_bytes();
        assert_eq!(status, StatusCode::OK, "{uri}: {body:?}");
        Ok(serde_json::from_slice(&body)?)
    }

    async fn uptime_of_group(&self, group: Uuid) -> Res<Value> {
        let uri = format!("/api/monitor-group/uptime-summary/{group}?timezone=Europe/Berlin");
        self.ask(Method::GET, &uri).await
    }

    async fn uptime_of_monitor(&self, monitor: Uuid) -> Res<Value> {
        let uri = format!("/api/monitor/uptime-summary/{monitor}?timezone=Europe/Berlin");
        self.ask(Method::GET, &uri).await
    }
}

/// The hours in each status over the days of `summary`: operational, degraded and offline.
fn hours_in_status(summary: &Value) -> Res<[f64; 3]> {
    let days = summary["buckets"].as_array().ok_or("no days")?;
    let mut hours = [0.0; 3];
    for day in days {
        let durations = day["statusDurations"].as_array().ok_or("no durations")?;
        for duration in durations {
            let status = &duration["monitorStatusId"];
            let place = [OPERATIONAL, DEGRADED, OFFLINE]
                .iter()
                .position(|id| *status == json!(id))
                .ok_or("a status the project does not have")?;
            hours[place] += duration["seconds"].as_f64().ok_or("no seconds")? / HOUR;
        }
    }
    Ok(hours)
}

/// Two monitors, one down for two days and one degraded and then down for one day in them, an
/// outage of a third at the same time, and one nobody checks: 480 hours, 72 of them bad.
#[tokio::test]
async fn a_group_is_as_well_as_its_worst_monitor_at_every_moment() -> Res<()> {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::new(pool).await?;
    let (up, degraded, down) = (Some(OPERATIONAL), Some(DEGRADED), Some(OFFLINE));
    let web = [(480.0, up), (240.0, down), (192.0, up)];
    let web = project.monitor("Website", Some(480.0), &web).await?;
    let database = [(480.0, up), (120.0, degraded), (108.0, down), (96.0, up)];
    let database = project.monitor("API", Some(480.0), &database).await?;
    let shop = [(480.0, up), (230.0, down), (200.0, up)];
    let shop = project.monitor("Website", Some(480.0), &shop).await?;
    let old = [(480.0, None)];
    let old = project.monitor("Website", Some(480.0), &old).await?;
    let group = project.group(&[web, database, shop, old]).await?;

    let summary = project.uptime_of_group(group).await?;
    assert_eq!(summary["coveredSeconds"], json!(480.0 * HOUR));
    assert_eq!(summary["downtimeSeconds"], json!(72.0 * HOUR));
    assert_eq!(hours_in_status(&summary)?, [408.0, 12.0, 60.0]);
    let days = summary["buckets"].as_array().ok_or("no days")?;
    assert_eq!(days.len(), 90);
    assert_eq!(summary["startDate"], "2026-09-21T22:00:00.000Z");
    assert_eq!(days[0]["bucketStart"], summary["startDate"]);
    assert_eq!(days[89]["bucketEnd"], "2026-12-20T12:00:00.000Z");
    // The day the outage of two days began, in Berlin.
    assert_eq!(
        days[79],
        json!({
            "bucketStart": "2026-12-09T23:00:00.000Z",
            "bucketEnd": "2026-12-10T23:00:00.000Z",
            "daySeconds": 24.0 * HOUR,
            "coveredSeconds": 24.0 * HOUR,
            "statusDurations": [
                { "monitorStatusId": OPERATIONAL, "seconds": 13.0 * HOUR },
                { "monitorStatusId": OFFLINE, "seconds": 11.0 * HOUR },
            ],
        })
    );

    // One of ten monitors is down all the time: the group is never up.
    let mut monitors = vec![
        project
            .monitor("Website", Some(48.0), &[(48.0, down)])
            .await?,
    ];
    for _ in 0..9 {
        monitors.push(
            project
                .monitor("Website", Some(48.0), &[(48.0, up)])
                .await?,
        );
    }
    let summary = project
        .uptime_of_group(project.group(&monitors).await?)
        .await?;
    assert_eq!(summary["coveredSeconds"], json!(48.0 * HOUR));
    assert_eq!(summary["downtimeSeconds"], json!(48.0 * HOUR));
    Ok(())
}

/// A monitor is in the status it was made with from its first check on, so one nothing has checked
/// yet has no uptime. Nothing checks a manual monitor: it counts from the start.
#[tokio::test]
async fn a_monitors_uptime_starts_with_its_first_check() -> Res<()> {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::new(pool).await?;
    let made = [(240.0, Some(OPERATIONAL))];
    let cases = [
        ("Website", Some(24.0), [24.0, 24.0, 24.0, 24.0]),
        ("Website", None, [0.0; 4]),
        ("Manual", None, [24.0, 168.0, 240.0, 240.0]),
    ];
    for (monitor_type, first_check, hours) in cases {
        let monitor = project.monitor(monitor_type, first_check, &made).await?;
        let summary = project.uptime_of_monitor(monitor).await?;
        let windows = summary["windows"].as_array().ok_or("no windows")?;
        let covered: Vec<(&Value, Option<f64>)> = windows
            .iter()
            .map(|window| (&window["key"], window["coveredSeconds"].as_f64()))
            .collect();
        let expected: Vec<(Value, Option<f64>)> = ["24h", "7d", "30d", "90d"]
            .iter()
            .zip(hours)
            .map(|(key, hours)| (json!(key), Some(hours * HOUR)))
            .collect();
        let expected: Vec<_> = expected.iter().map(|(key, hours)| (key, *hours)).collect();
        assert_eq!(
            covered, expected,
            "{monitor_type} first checked {first_check:?}"
        );
        // The days say the same as the figure over all of them.
        assert_eq!(hours_in_status(&summary)?, [hours[3], 0.0, 0.0]);
        assert_eq!(windows[3]["startDate"], summary["startDate"]);
        assert_eq!(summary["isComplete"], true);
        assert_eq!(summary["completeFrom"], Value::Null);
    }
    Ok(())
}

/// A row as the old server answered it (recorded 2026-12-23), but for its ids and times.
#[tokio::test]
async fn a_groups_events_are_answered_as_the_api_lists_status_events() -> Res<()> {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::new(pool).await?;
    let history = [
        (2_400.0, Some(OFFLINE)),
        (2_200.0, Some(OPERATIONAL)),
        (24.0, None),
        (12.0, Some(DEGRADED)),
    ];
    let web = project.monitor("Website", Some(2_400.0), &history).await?;
    let other = [(100.0, Some(OPERATIONAL))];
    let other = project.monitor("Website", Some(100.0), &other).await?;
    let retired = project.monitor("Website", Some(100.0), &history).await?;
    sqlx::query(r#"UPDATE "Monitor" SET "isArchived" = true WHERE "_id" = $1"#)
        .bind(retired)
        .execute(&project.pool)
        .await?;
    let group = project.group(&[web, other, retired]).await?;

    let uri = format!("/api/monitor-group/timeline/{group}");
    let answer = project.ask(Method::POST, &uri).await?;
    assert_eq!(
        (&answer["count"], &answer["skip"], &answer["limit"]),
        (&json!(4), &json!(0), &json!(10))
    );
    let events = answer["data"].as_array().ok_or("no events")?;
    let of_monitors: Vec<&Value> = events
        .iter()
        .map(|row| &row["monitorId"]["value"])
        .collect();
    assert_eq!(
        of_monitors,
        [&json!(web), &json!(other), &json!(web), &json!(web)]
    );
    assert_eq!(
        events[0],
        json!({
            "_id": events[0]["_id"],
            "createdAt": { "_type": "DateTime", "value": events[0]["createdAt"]["value"] },
            "endsAt": { "_type": "DateTime", "value": "2026-12-19T12:00:00.000Z" },
            "isMonitoringOff": false,
            "monitorId": { "_type": "ObjectID", "value": web },
            "monitorStatus": {
                "_id": OPERATIONAL,
                "color": { "_type": "Color", "value": "#2ab57d" },
                "isOperationalState": true,
                "name": "Operational",
                "priority": 1,
            },
            "startsAt": { "_type": "DateTime", "value": "2026-09-19T20:00:00.000Z" },
        })
    );
    assert!(events[0]["_id"].is_string() && events[0]["createdAt"]["value"].is_string());
    assert_eq!(events[2]["isMonitoringOff"], true);
    assert_eq!(events[3]["endsAt"], Value::Null);
    Ok(())
}
