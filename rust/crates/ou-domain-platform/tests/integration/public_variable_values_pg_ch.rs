//! The pickers of a public dashboard's variables offer its visitors what they offer its team
//! (#20422): the values of an attribute, asked signed in
//! (`POST /telemetry/metrics/get-attribute-values`) and by a visitor
//! (`POST /dashboard/attribute-values/:id`).

use crate::common::{self, send_json, TestResult};
use crate::public_metrics_are_the_teams_pg_ch::AnOwnerOf;
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::ClickHouseClient;
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState,
};
use ou_domain_platform::testing::ensure_project;
use ou_wire::UNEXPLAINED_SERVER_ERROR;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// A project's dashboard with variables of its metrics' attributes, open to its team and to a
/// visitor.
struct Pickers {
    team: Router,
    visitor: Router,
    dashboard_id: Uuid,
}

impl Pickers {
    async fn new(
        pool: &sqlx::PgPool,
        clickhouse: &ClickHouseClient,
        points: &[(DateTime<Utc>, Value)],
    ) -> TestResult<Self> {
        let project_id = Uuid::new_v4();
        ensure_project(pool, project_id).await?;
        let dashboard_id = Uuid::new_v4();
        let variable = |name: &str, attribute: &str| {
            json!({
                "id": Uuid::new_v4().to_string(),
                "name": name,
                "type": "Telemetry Attribute",
                "attributeKey": attribute,
            })
        };
        let mut host = variable("host", "resource.host.name");
        host["resourceScope"] = json!("Host");
        let variables = [
            variable("environment", "deployment.environment"),
            variable("pod", "k8s.pod.name"),
            variable("region", "cloud.region"),
            host,
        ];
        sqlx::query(
            r#"INSERT INTO "Dashboard" (
                   "_id", "projectId", "name", "slug", "isPublicDashboard", "isArchived",
                   "enableMasterPassword", "requireSignIn", "dashboardViewConfig",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, 'Checkout', $3, TRUE, FALSE, FALSE, FALSE, $4, 1, 'System', NOW(), NOW())"#,
        )
        .bind(dashboard_id)
        .bind(project_id)
        .bind(format!("checkout-{}", dashboard_id.simple()))
        .bind(json!({ "variables": variables, "components": [] }))
        .execute(pool)
        .await?;

        let mut rows = String::new();
        for (at, attributes) in points {
            let row = json!({
                "_id": Uuid::new_v4().to_string(),
                "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
                "projectId": project_id.to_string(),
                "primaryEntityId": "11111111-1111-4111-8111-111111111111",
                "name": "queue.size",
                "metricPointType": "Gauge",
                "value": 1,
                "time": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
                "timeUnixNano": at.timestamp_nanos_opt(),
                "attributes": attributes,
                "retentionDate": "2099-01-01 00:00:00",
            });
            rows.push_str(&row.to_string());
            rows.push('\n');
        }
        clickhouse
            .insert_json_each_row_bytes("MetricItemV3", rows.as_bytes())
            .await?;

        let config = PlatformConfig::default();
        // Those who ask in this test ask within the same five minutes.
        config.set_now(Some(Utc::now()));
        let store = PgPlatformStore::new(pool.clone(), &config).with_clickhouse(clickhouse.clone());
        let state = PlatformDomainState::with_components(
            config,
            Arc::new(store),
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
            Arc::new(InMemoryHealthProbe::default()),
        );
        Ok(Self {
            team: analytics_router(Arc::new(AnalyticsApiState::new(
                clickhouse.clone(),
                Arc::new(AnOwnerOf(project_id)),
            ))),
            visitor: common::router(Arc::new(state)),
            dashboard_id,
        })
    }

    /// The values the team is offered to `asked`.
    async fn to_the_team(&self, asked: &Value) -> TestResult<Vec<String>> {
        let uri = "/telemetry/metrics/get-attribute-values";
        let answer = send_json(&self.team, Method::POST, uri, &[], asked).await?;
        assert_eq!(answer.status, StatusCode::OK, "{asked}: {}", answer.text()?);
        Ok(serde_json::from_value(answer.json()?["values"].take())?)
    }

    /// What a visitor is answered to `asked`.
    async fn to_a_visitor(&self, asked: &Value) -> TestResult<(StatusCode, Value)> {
        let uri = format!("/api/dashboard/attribute-values/{}", self.dashboard_id);
        let answer = send_json(&self.visitor, Method::POST, &uri, &[], asked).await?;
        Ok((answer.status, answer.json()?))
    }
}

/// The values of the last day, at most 100 of them, and of a variable with a Resource Type those
/// of that type: the same for a visitor and for the team, whatever else the visitor sends.
#[tokio::test]
async fn a_visitor_picks_from_the_values_the_team_picks_from() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&["MetricItemV3"]).await?);
    let ago = |age: Duration| Utc::now() - age;
    let environment = |name: &str| json!({ "deployment.environment": name });
    let mut points = vec![
        (ago(Duration::minutes(10)), environment("production")),
        (ago(Duration::hours(23)), environment("staging")),
        (ago(Duration::hours(26)), environment("retired")),
        (ago(Duration::days(6)), environment("long gone")),
        (ago(Duration::minutes(10)), environment(&"a".repeat(1_001))),
        // OpenTelemetry names it on the resource. A point's own comes first (#20429).
        (
            ago(Duration::minutes(10)),
            json!({ "resource.deployment.environment": "qa" }),
        ),
        (
            ago(Duration::minutes(10)),
            json!({
                "deployment.environment": "production",
                "resource.deployment.environment": "shared",
            }),
        ),
        (
            ago(Duration::minutes(10)),
            json!({ "resource.host.name": "web-1" }),
        ),
        (
            ago(Duration::minutes(10)),
            json!({ "resource.host.name": "node-7", "resource.k8s.node.name": "node-7" }),
        ),
    ];
    points.extend((0..150).map(|n| {
        let pod = json!({ "k8s.pod.name": format!("checkout-{n}") });
        (ago(Duration::minutes(5)), pod)
    }));
    let pickers = Pickers::new(&pool, &clickhouse, &points).await?;

    for (asked, offered) in [
        (
            json!({ "attributeKey": "deployment.environment" }),
            json!(["production", "qa", "staging"]),
        ),
        (
            json!({ "attributeKey": "resource.host.name", "resourceScope": "Host" }),
            json!(["web-1"]),
        ),
        (json!({ "attributeKey": "cloud.region" }), json!([])),
    ] {
        assert_eq!(
            json!(pickers.to_the_team(&asked).await?),
            offered,
            "{asked}"
        );
        let (status, answer) = pickers.to_a_visitor(&asked).await?;
        assert_eq!(status, StatusCode::OK, "{asked}: {answer}");
        assert_eq!(answer, json!({ "values": offered }), "{asked}");

        let mut more = asked.clone();
        for (field, value) in [
            ("startTime", json!(ago(Duration::days(7)).to_rfc3339())),
            ("endTime", json!(ago(Duration::days(1)).to_rfc3339())),
            ("metricName", json!("another.metric")),
            ("telemetryType", json!("Log")),
        ] {
            more[field] = value;
        }
        let (status, answer) = pickers.to_a_visitor(&more).await?;
        assert_eq!(status, StatusCode::OK, "{more}: {answer}");
        assert_eq!(answer, json!({ "values": offered }), "{more}");
    }

    let pods = json!({ "attributeKey": "k8s.pod.name" });
    assert_eq!(pickers.to_the_team(&pods).await?.len(), 100);
    let (status, answer) = pickers.to_a_visitor(&pods).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["values"].as_array().map(Vec::len), Some(100));

    // A part of a name finds one past the first 100, and none that is not of this day (#20427).
    for (attribute, typed, found) in [
        ("k8s.pod.name", "OUT-99", json!(["checkout-99"])),
        ("deployment.environment", "ging", json!(["staging"])),
        ("deployment.environment", "gone", json!([])),
    ] {
        let asked = json!({ "attributeKey": attribute, "searchText": typed });
        assert_eq!(json!(pickers.to_the_team(&asked).await?), found, "{asked}");
        let (status, answer) = pickers.to_a_visitor(&asked).await?;
        assert_eq!(status, StatusCode::OK, "{asked}: {answer}");
        assert_eq!(answer, json!({ "values": found }), "{asked}");
    }

    // Only what the dashboard's own variables read, on the kind of resource they name.
    for asked in [
        json!({ "attributeKey": "http.route" }),
        json!({ "attributeKey": "resource.host.name", "resourceScope": "KubernetesCluster" }),
        json!({ "attributeKey": "" }),
    ] {
        let (status, answer) = pickers.to_a_visitor(&asked).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{asked}: {answer}");
    }
    pool.close().await;
    Ok(())
}

/// What a picker offers is read once for all who open the dashboard within five minutes, and a
/// read that fails is told and not kept.
#[tokio::test]
async fn visitors_share_what_was_read_for_the_first() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&["MetricItemV3"]).await?);
    let point = json!({ "deployment.environment": "production", "cloud.region": "eu-west-1" });
    let points = [(Utc::now() - Duration::minutes(10), point)];
    let pickers = Pickers::new(&pool, &clickhouse, &points).await?;
    let environment = json!({ "attributeKey": "deployment.environment" });
    let region = json!({ "attributeKey": "cloud.region" });
    let offered = |value: &str| (StatusCode::OK, json!({ "values": [value] }));

    assert_eq!(
        pickers.to_a_visitor(&environment).await?,
        offered("production")
    );
    // The next is answered while there is nothing to read.
    let table = format!("`{}`.MetricItemV3", clickhouse.database());
    let away = format!("`{}`.MetricItemAway", clickhouse.database());
    clickhouse
        .execute(&format!("RENAME TABLE {table} TO {away}"))
        .await?;
    let mut typed = environment.clone();
    for asked in ["", "prod"] {
        typed["searchText"] = json!(asked);
        assert_eq!(pickers.to_a_visitor(&typed).await?, offered("production"));
    }
    let (status, answer) = pickers.to_a_visitor(&region).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{answer}");
    // What failed is for the log, not for a visitor.
    let told = answer["message"].as_str().unwrap_or_default();
    assert!(told.contains(UNEXPLAINED_SERVER_ERROR), "{answer}");
    clickhouse
        .execute(&format!("RENAME TABLE {away} TO {table}"))
        .await?;
    assert_eq!(pickers.to_a_visitor(&region).await?, offered("eu-west-1"));
    pool.close().await;
    Ok(())
}
