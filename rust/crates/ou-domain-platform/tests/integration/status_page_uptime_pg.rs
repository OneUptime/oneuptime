//! `POST /status-page/uptime/{statusPageId}` over HTTP, of pages kept in PostgreSQL (#17035): the
//! status and the uptime of each resource and each group, as the page itself shows them.

use crate::common::contents::{iso, new_id, oid};
use crate::common::{self, send_json, TestResult};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, SubsecRound, Utc};
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore,
};
use ou_domain_platform::testing::TwinStore;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;

const DAY: f64 = 86_400.0;

/// A public page of a project with the statuses Operational, Degraded and Offline.
struct Page {
    store: Arc<TwinStore>,
    router: Router,
    project: String,
    page: String,
    now: DateTime<Utc>,
    operational: String,
    degraded: String,
    offline: String,
}

impl Page {
    /// A page that counts Offline as downtime.
    async fn new(pool: &PgPool) -> TestResult<Self> {
        let config = PlatformConfig::default();
        let store = TwinStore::over(pool.clone(), &config);
        let state = Arc::new(PlatformDomainState::with_components(
            config,
            Arc::clone(&store) as Arc<dyn PlatformStore>,
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
            Arc::new(InMemoryHealthProbe::default()),
        ));
        let now = Utc::now().trunc_subsecs(0);
        state.config.set_now(Some(now));
        let page = Self {
            store,
            router: common::router(state),
            project: new_id(),
            page: new_id(),
            now,
            operational: new_id(),
            degraded: new_id(),
            offline: new_id(),
        };
        for (id, name, color, priority) in [
            (&page.operational, "Operational", "#2ab57d", 1),
            (&page.degraded, "Degraded", "#ffb300", 2),
            (&page.offline, "Offline", "#e74c3c", 3),
        ] {
            page.seed(
                "MonitorStatus",
                json!({
                    "_id": id, "name": name, "color": color, "priority": priority,
                    "isOperationalState": name == "Operational",
                    "isOfflineState": name == "Offline",
                }),
            )
            .await?;
        }
        page.seed(
            "StatusPage",
            json!({ "_id": page.page, "name": "Acme Status", "isPublicStatusPage": true }),
        )
        .await?;
        page.store
            .seed_row(
                "StatusPageDownMonitorStatus",
                json!({ "statusPageId": page.page, "monitorStatusId": page.offline }),
            )
            .await?;
        Ok(page)
    }

    /// Keeps a row of the project, and answers its id.
    async fn seed(&self, table: &str, mut row: Value) -> TestResult<String> {
        if row["_id"].is_null() {
            row["_id"] = json!(new_id());
        }
        row["projectId"] = json!(self.project);
        let id = row["_id"].as_str().unwrap_or_default().to_string();
        self.store.seed_row(table, row).await?;
        Ok(id)
    }

    /// A monitor with this status now, and this history: each status, or none while its monitoring
    /// was off, and how many days ago it began. The last one is still open.
    async fn monitor(
        &self,
        status: &str,
        history: &[(Option<&str>, f64)],
        settings: Value,
    ) -> TestResult<String> {
        let mut monitor = json!({
            "name": "API", "monitorType": "Manual", "currentMonitorStatusId": status,
        });
        for (column, value) in settings.as_object().into_iter().flatten() {
            monitor[column] = value.clone();
        }
        let monitor = self.seed("Monitor", monitor).await?;
        for (at, (status_then, days_ago)) in history.iter().enumerate() {
            let ends_at = history
                .get(at + 1)
                .map(|(_, next)| iso(self.days_ago(*next)));
            self.seed(
                "MonitorStatusTimeline",
                json!({
                    "monitorId": monitor, "monitorStatusId": status_then.unwrap_or(status),
                    "isMonitoringOff": status_then.is_none(),
                    "startsAt": iso(self.days_ago(*days_ago)), "endsAt": ends_at,
                }),
            )
            .await?;
        }
        Ok(monitor)
    }

    async fn group(&self, name: &str, settings: Value) -> TestResult<String> {
        let mut group = json!({
            "statusPageId": self.page, "name": name, "order": 1,
            "showCurrentStatus": true, "showUptimePercent": true,
        });
        for (column, value) in settings.as_object().into_iter().flatten() {
            group[column] = value.clone();
        }
        self.seed("StatusPageGroup", group).await
    }

    /// A resource that shows its status and its uptime: `what` it shows, and its settings.
    async fn resource(&self, name: &str, group: Option<&str>, what: Value) -> TestResult<String> {
        let mut resource = json!({
            "statusPageId": self.page, "displayName": name, "order": 1, "statusPageGroupId": group,
            "showCurrentStatus": true, "showUptimePercent": true,
        });
        for (column, value) in what.as_object().into_iter().flatten() {
            resource[column] = value.clone();
        }
        self.seed("StatusPageResource", resource).await
    }

    fn days_ago(&self, days: f64) -> DateTime<Utc> {
        self.now - Duration::seconds((days * DAY).round() as i64)
    }

    async fn uptime(&self, body: &Value) -> TestResult<Value> {
        let answer = self.ask(body).await?;
        assert_eq!(answer.status, StatusCode::OK, "{body}: {}", answer.text()?);
        answer.json()
    }

    async fn ask(&self, body: &Value) -> TestResult<common::HttpResponse> {
        let uri = format!("/api/status-page/uptime/{}", self.page);
        send_json(&self.router, Method::POST, &uri, &[], body).await
    }

    /// The uptime over the ten days before now, which every history here covers.
    async fn ten_days(&self) -> TestResult<Value> {
        self.uptime(&json!({ "startDate": iso(self.days_ago(10.0)), "endDate": iso(self.now) }))
            .await
    }

    /// A status as the endpoint documents it.
    fn status(&self, id: &str, name: &str, color: &str, priority: i64) -> Value {
        json!({
            "_id": id, "name": name, "color": { "_type": "Color", "value": color },
            "priority": priority, "isOperationalState": name == "Operational",
            "isOfflineState": name == "Offline",
        })
    }
}

/// The entry of `list` named `name` under `column`.
fn named<'a>(list: &'a Value, column: &str, name: &str) -> TestResult<&'a Value> {
    list.as_array()
        .into_iter()
        .flatten()
        .find(|entry| entry[column] == name)
        .ok_or_else(|| format!("no {name} in {list}").into())
}

fn group_named<'a>(answer: &'a Value, name: &str) -> TestResult<&'a Value> {
    named(&answer["groupUptimes"], "statusPageGroupName", name)
}

/// `StatusPageGroupStatusAggregationUtil.computeGroupStatuses`: a group of an operational and a
/// degraded resource, with a nested group whose monitor is offline, under each rule; and the group
/// above them all.
#[tokio::test]
async fn a_group_has_the_status_its_rule_gives_what_is_beneath_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let page = Page::new(&pool).await?;
    let mut monitors = Vec::new();
    for status in [&page.operational, &page.degraded, &page.offline] {
        monitors.push(
            page.monitor(status, &[(Some(status), 12.0)], json!({}))
                .await?,
        );
    }
    let above = page
        .group("Everything", json!({ "statusAggregation": "Best Status" }))
        .await?;
    let offline = page.status(&page.offline, "Offline", "#e74c3c", 3);
    let degraded = page.status(&page.degraded, "Degraded", "#ffb300", 2);
    let operational = page.status(&page.operational, "Operational", "#2ab57d", 1);
    let rules = [
        ("Worst Status", None, &offline),
        ("Partial Outage", None, &degraded),
        ("Threshold", Some(30), &offline),
        ("Threshold", Some(40), &degraded),
        ("Best Status", None, &operational),
    ];
    for (rule, threshold, _) in &rules {
        let name = format!("{rule} {threshold:?}");
        let group = page
            .group(
                &name,
                json!({
                    "parentStatusPageGroupId": above, "statusAggregation": rule,
                    "offlineThresholdPercent": threshold,
                }),
            )
            .await?;
        let nested = page
            .group(
                &format!("Beneath {name}"),
                json!({ "parentStatusPageGroupId": group }),
            )
            .await?;
        for (monitor, group) in monitors.iter().zip([&group, &group, &nested]) {
            page.resource("API", Some(group), json!({ "monitorId": monitor }))
                .await?;
        }
    }

    let answer = page.uptime(&json!({})).await?;
    for (rule, threshold, expected) in &rules {
        let name = format!("{rule} {threshold:?}");
        let mut status = group_named(&answer, &name)?["currentStatus"].clone();
        // Not named in the documentation: whether the status is still offered.
        if let Some(status) = status.as_object_mut() {
            status.remove("isArchived");
        }
        assert_eq!(status, **expected, "{name}");
        let nested = group_named(&answer, &format!("Beneath {name}"))?;
        assert_eq!(
            nested["currentStatus"]["_id"],
            json!(page.offline),
            "{name}"
        );
    }
    let everything = group_named(&answer, "Everything")?;
    assert_eq!(everything["currentStatus"]["_id"], json!(page.operational));
    assert_eq!(everything["isMonitored"], json!(true));
    Ok(())
}

/// A resource whose monitoring is off keeps the uptime of the time it was on, and so does its
/// group; both have no status now, for nothing checks them.
#[tokio::test]
async fn time_with_monitoring_off_is_left_out_and_the_time_before_it_counts() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let page = Page::new(&pool).await?;
    // Ten days: one offline, seven up, and two with its monitoring off.
    let switched_off = page
        .monitor(
            &page.operational,
            &[
                (Some(&page.offline), 10.0),
                (Some(&page.operational), 9.0),
                (None, 2.0),
            ],
            json!({ "disableActiveMonitoring": true }),
        )
        .await?;
    let group = page.group("Paused", json!({})).await?;
    page.resource("API", Some(&group), json!({ "monitorId": switched_off }))
        .await?;
    // Checked by nothing yet, so there is nothing to tell of it.
    let new = page
        .monitor(
            &page.operational,
            &[(Some(&page.operational), 1.0)],
            json!({ "monitorType": "Website" }),
        )
        .await?;
    // Node's release says when it had noted each monitor's first check.
    sqlx::query(
        r#"INSERT INTO "DataMigrations" ("version", "name", "executed", "executedAt")
           VALUES (1, 'BackfillMonitorFirstMeasuredAtForUptimeHistory', TRUE, NOW())"#,
    )
    .execute(&pool)
    .await?;
    page.resource("New API", None, json!({ "monitorId": new }))
        .await?;

    let answer = page.ten_days().await?;
    let paused = group_named(&answer, "Paused")?;
    // Seven of eight days are 87.5 %.
    for entry in [paused, &paused["statusPageResourceUptimes"][0]] {
        assert_eq!(entry["uptimePercent"], json!(87.5), "{entry}");
        assert_eq!(entry["isMonitored"], json!(false), "{entry}");
        assert_eq!(entry["currentStatus"], Value::Null, "{entry}");
    }
    let new = named(
        &answer["statusPageResourceUptimes"],
        "statusPageResourceName",
        "New API",
    )?;
    assert_eq!(new["uptimePercent"], Value::Null);
    assert_eq!(new["isMonitored"], json!(false));
    Ok(())
}

/// Down is the time in one of the page's "Counts as downtime" statuses, for a monitor group the
/// time any of its monitors is, never the time ahead, and never rounded up.
#[tokio::test]
async fn uptime_is_measured_as_the_page_measures_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let page = Page::new(&pool).await?;
    let (up, slow, down) = (
        page.operational.as_str(),
        page.degraded.as_str(),
        page.offline.as_str(),
    );
    // 320 seconds offline in ten days are 99.96296 %.
    let blip = 320.0 / DAY;
    let flicker = page
        .monitor(
            up,
            &[(Some(up), 10.0), (Some(down), 5.0), (Some(up), 5.0 - blip)],
            json!({}),
        )
        .await?;
    for (precision, _) in PRECISIONS {
        page.resource(
            precision,
            None,
            json!({ "monitorId": flicker, "uptimePercentPrecision": precision }),
        )
        .await?;
    }
    // Two days degraded are no downtime, a day offline is.
    let slow_once = page
        .monitor(
            up,
            &[
                (Some(up), 10.0),
                (Some(slow), 8.0),
                (Some(down), 6.0),
                (Some(up), 5.0),
            ],
            json!({}),
        )
        .await?;
    page.resource("Slow once", None, json!({ "monitorId": slow_once }))
        .await?;
    // Offline from the 6th to the 5th day before now, and from halfway through that for a day more:
    // a day and a half in which one of the two was down.
    let half_later = page
        .monitor(
            up,
            &[(Some(up), 10.0), (Some(down), 5.5), (Some(up), 4.5)],
            json!({}),
        )
        .await?;
    let both = page.seed("MonitorGroup", json!({ "name": "Both" })).await?;
    for monitor in [&slow_once, &half_later] {
        page.seed(
            "MonitorGroupResource",
            json!({ "monitorGroupId": both, "monitorId": monitor }),
        )
        .await?;
    }
    page.resource("Both", None, json!({ "monitorGroupId": both }))
        .await?;
    let hidden = page
        .resource(
            "Hidden",
            None,
            json!({ "monitorId": slow_once, "showUptimePercent": false }),
        )
        .await?;

    let answer = page.ten_days().await?;
    let percent_of = |answer: &Value, name: &str| -> TestResult<Value> {
        let resources = &answer["statusPageResourceUptimes"];
        Ok(named(resources, "statusPageResourceName", name)?["uptimePercent"].clone())
    };
    for (precision, percent) in PRECISIONS {
        assert_eq!(
            percent_of(&answer, precision)?.as_f64(),
            Some(percent),
            "{precision}"
        );
    }
    assert_eq!(percent_of(&answer, "Slow once")?, json!(90));
    assert_eq!(percent_of(&answer, "Both")?, json!(85));
    assert_eq!(percent_of(&answer, "Hidden")?, Value::Null, "{hidden}");

    // A range that reaches ten days ahead covers the ten days that have been, no more.
    let ahead = page
        .uptime(&json!({
            "startDate": iso(page.days_ago(10.0)), "endDate": iso(page.days_ago(-10.0)),
        }))
        .await?;
    assert_eq!(percent_of(&ahead, "Slow once")?, json!(90));

    // A page that counts no status as downtime has none.
    sqlx::query(r#"DELETE FROM "StatusPageDownMonitorStatus" WHERE "statusPageId" = $1::uuid"#)
        .bind(&page.page)
        .execute(&pool)
        .await?;
    let answer = page.ten_days().await?;
    for name in ["Slow once", "Both", "99% (No Decimal)"] {
        assert_eq!(percent_of(&answer, name)?, json!(100), "{name}");
    }
    Ok(())
}

/// Each precision a page can be saved with (`UptimePrecision`), and 99.96296 % in it.
const PRECISIONS: [(&str, f64); 4] = [
    ("99% (No Decimal)", 99.0),
    ("99.9% (One Decimal)", 99.9),
    ("99.99% (Two Decimal)", 99.96),
    ("99.999% (Three Decimal)", 99.962),
];

/// The shape the public API documents, and the dates it takes.
#[tokio::test]
async fn ids_and_dates_are_as_documented() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let page = Page::new(&pool).await?;
    let monitor = page
        .monitor(
            &page.operational,
            &[(Some(&page.operational), 12.0)],
            json!({}),
        )
        .await?;
    let web = page.group("Web", json!({})).await?;
    let nested = page
        .group("Edge", json!({ "parentStatusPageGroupId": web }))
        .await?;
    let app = page
        .resource("Web app", Some(&nested), json!({ "monitorId": monitor }))
        .await?;
    let api = page
        .resource("API", None, json!({ "monitorId": monitor }))
        .await?;

    let day = page.days_ago(9.0).format("%Y-%m-%d").to_string();
    let answer = page.uptime(&json!({ "startDate": day })).await?;
    assert_eq!(answer["startDate"], json!(format!("{day}T00:00:00.000Z")));
    assert_eq!(answer["endDate"], json!(iso(page.now)));
    let ungrouped = &answer["statusPageResourceUptimes"];
    assert_eq!(ungrouped.as_array().map(Vec::len), Some(1));
    assert_eq!(ungrouped[0]["statusPageResourceId"], oid(&api));
    assert_eq!(ungrouped[0]["uptimePercent"], json!(100));
    let web_uptime = group_named(&answer, "Web")?;
    assert_eq!(web_uptime["statusPageGroupId"], oid(&web));
    assert_eq!(web_uptime["parentStatusPageGroupId"], Value::Null);
    assert_eq!(web_uptime["statusPageResourceUptimes"], json!([]));
    let edge = group_named(&answer, "Edge")?;
    assert_eq!(edge["parentStatusPageGroupId"], oid(&web));
    assert_eq!(
        edge["statusPageResourceUptimes"][0]["statusPageResourceId"],
        oid(&app)
    );

    // "14 days ago" to now without dates, and with an end alone.
    let two_weeks_ago = json!(iso(page.days_ago(14.0)));
    for (body, end) in [
        (json!({}), page.now),
        (json!({ "startDate": "", "endDate": null }), page.now),
        (
            json!({ "endDate": iso(page.days_ago(3.0)) }),
            page.days_ago(3.0),
        ),
    ] {
        let answer = page.uptime(&body).await?;
        assert_eq!(answer["startDate"], two_weeks_ago, "{body}");
        assert_eq!(answer["endDate"], json!(iso(end)), "{body}");
    }
    for refused in [
        json!({ "startDate": "last week" }),
        json!({ "endDate": { "from": "now" } }),
        json!({ "startDate": iso(page.now), "endDate": iso(page.days_ago(1.0)) }),
        json!({ "startDate": iso(page.days_ago(91.0)) }),
    ] {
        assert_eq!(
            page.ask(&refused).await?.status,
            StatusCode::BAD_REQUEST,
            "{refused}"
        );
    }
    Ok(())
}
