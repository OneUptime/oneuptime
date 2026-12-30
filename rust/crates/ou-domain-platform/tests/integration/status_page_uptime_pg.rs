//! `POST /status-page/uptime/{statusPageId}` over HTTP, of pages kept in PostgreSQL (#17035): the
//! status and the uptime of each resource and each group, as the page itself shows them.

use crate::common::contents::{iso, new_id, oid};
use crate::common::{self, send_json, TestResult};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, SubsecRound, Utc};
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryOAuthProvider, PlatformConfig, PlatformDomainState,
    PlatformStore,
};
use ou_domain_platform::testing::TwinStore;
use ou_model_hooks::service_hours::testing::{stored, Window, OFFICE};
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
        Self::at(pool, Utc::now().trunc_subsecs(0)).await
    }

    /// [`Self::new`], read at `now`.
    async fn at(pool: &PgPool, now: DateTime<Utc>) -> TestResult<Self> {
        let config = PlatformConfig::default();
        let store = TwinStore::over(pool.clone(), &config);
        let state = Arc::new(PlatformDomainState::with_components(
            config,
            Arc::clone(&store) as Arc<dyn PlatformStore>,
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
        ));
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

/// A moment of March 2046, "14 09:00".
fn march(time: &str) -> TestResult<DateTime<Utc>> {
    Ok(format!("2046-03-{}:00Z", time.replace(' ', "T")).parse()?)
}

/// A page of a shop's two monitors, read on Monday the 19th at eight in the morning, whose uptime
/// is told to two decimals. Everything is up from the first of the month, but for these times.
struct ShopPage {
    page: Page,
    pool: PgPool,
    shop: String,
}

impl ShopPage {
    /// The shop's own monitor: down on Monday from closing time to Tuesday's opening time, on
    /// Wednesday from nine to one, and all Saturday.
    const SHOP: [(&'static str, &'static str); 3] = [
        ("12 17:00", "13 09:00"),
        ("14 09:00", "14 13:00"),
        ("17 00:00", "18 00:00"),
    ];
    /// The one of its stock: down on Thursday, for an hour before closing time and one after it.
    const STOCK: [(&'static str, &'static str); 1] = [("15 16:00", "15 18:00")];

    async fn new(pool: PgPool) -> TestResult<Self> {
        let page = Page::at(&pool, march("19 08:00")?).await?;
        let shop = Self::monitor(&page, &Self::SHOP).await?;
        let stock = Self::monitor(&page, &Self::STOCK).await?;
        let both = page.seed("MonitorGroup", json!({ "name": "Both" })).await?;
        for monitor in [&shop, &stock] {
            let member = json!({ "monitorGroupId": both, "monitorId": monitor });
            page.seed("MonitorGroupResource", member).await?;
        }
        for (name, what) in [
            ("Shop", json!({ "monitorId": shop })),
            ("Stock", json!({ "monitorId": stock })),
            ("Both", json!({ "monitorGroupId": both })),
        ] {
            let mut what = what;
            what["uptimePercentPrecision"] = json!("99.99% (Two Decimal)");
            what["showStatusHistoryChart"] = json!(true);
            page.resource(name, None, what).await?;
        }
        Ok(Self { page, pool, shop })
    }

    async fn monitor(page: &Page, outages: &[(&str, &str)]) -> TestResult<String> {
        let days_ago = |time: &str| -> TestResult<f64> {
            Ok((page.now - march(time)?).num_seconds() as f64 / DAY)
        };
        let (up, down) = (page.operational.as_str(), page.offline.as_str());
        let mut history = vec![(Some(up), days_ago("01 00:00")?)];
        for (from, to) in outages {
            history.push((Some(down), days_ago(from)?));
            history.push((Some(up), days_ago(to)?));
        }
        page.monitor(up, &history, json!({})).await
    }

    /// Has the page measured in `windows`, on UTC's clock, but for the holidays of `calendar`.
    async fn measured_in(&self, windows: &[Window<'_>], calendar: Option<&str>) -> TestResult {
        self.measured_on("UTC", windows, calendar).await
    }

    /// [`Self::measured_in`], on the clock of `timezone`.
    async fn measured_on(
        &self,
        timezone: &str,
        windows: &[Window<'_>],
        calendar: Option<&str>,
    ) -> TestResult {
        sqlx::query(
            r#"UPDATE "StatusPage" SET "serviceHours" = $2, "serviceHoursTimezone" = $3,
                   "serviceHoursHolidayCalendarId" = $4::uuid WHERE "_id" = $1::uuid"#,
        )
        .bind(&self.page.page)
        .bind(stored(timezone, windows)?)
        .bind(timezone)
        .bind(calendar)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// A calendar with a holiday on Wednesday the 14th.
    async fn wednesday_off(&self) -> TestResult<String> {
        let calendar = json!({ "name": "Closed days" });
        let calendar = self.page.seed("HolidayCalendar", calendar).await?;
        let holiday = json!({
            "holidayCalendarId": calendar, "name": "Stocktaking",
            "startsOn": "2046-03-14", "endsOn": "2046-03-14",
        });
        self.page.seed("Holiday", holiday).await?;
        Ok(calendar)
    }

    /// The uptime of the shop, of its stock and of both from `start` to `end`, and the answer.
    async fn uptime(&self, start: &str, end: &str) -> TestResult<([Value; 3], Value)> {
        let range = json!({ "startDate": iso(march(start)?), "endDate": iso(march(end)?) });
        let answer = self.page.uptime(&range).await?;
        let resources = &answer["statusPageResourceUptimes"];
        let mut percents = [Value::Null, Value::Null, Value::Null];
        for (percent, name) in percents.iter_mut().zip(["Shop", "Stock", "Both"]) {
            let resource = named(resources, "statusPageResourceName", name)?;
            assert_eq!(resource["isMonitored"], json!(true), "{resource}");
            assert_eq!(resource["currentStatus"]["name"], json!("Operational"));
            *percent = resource["uptimePercent"].clone();
        }
        Ok((percents, answer))
    }

    /// What a reader's browser draws: the page's own settings, and the days of the shop.
    async fn overview(&self) -> TestResult<(Value, Vec<Value>)> {
        let mut answer = self.overview_in("UTC").await?;
        let days = self.days_of_the_shop(&answer)?;
        Ok((answer["statusPage"].take(), days))
    }

    /// The overview, for a reader in `timezone`.
    async fn overview_in(&self, timezone: &str) -> TestResult<Value> {
        let uri = format!("/api/status-page/overview/{}", self.page.page);
        let reader = json!({ "timezone": timezone });
        let answer = send_json(&self.page.router, Method::POST, &uri, &[], &reader).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.text()?);
        Ok(answer.json()?)
    }

    fn days_of_the_shop(&self, overview: &Value) -> TestResult<Vec<Value>> {
        let monitors = &overview["uptimeDailyAggregate"]["monitors"];
        let days = named(monitors, "monitorId", &self.shop)?["buckets"].as_array();
        Ok(days.ok_or("no days")?.clone())
    }
}

/// A shop that is down at night has kept what it promises (#1599). A range with no service hours
/// in it has no uptime, and the answer says which hours it is of, not whose holidays they leave
/// out.
#[tokio::test]
async fn a_pages_uptime_is_of_its_service_hours() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = ShopPage::new(pool).await?;
    let week = ("12 00:00", "19 00:00");

    // Of the week's 168 hours the shop was down for 44, its stock for two, one of them for 46.
    let (percents, answer) = shop.uptime(week.0, week.1).await?;
    assert_eq!(percents, [json!(73.8), json!(98.8), json!(72.61)]);
    assert!(answer.get("serviceHours").is_none(), "{answer}");

    // Of its 40 service hours, for four, one and five.
    shop.measured_in(&OFFICE, None).await?;
    let (percents, answer) = shop.uptime(week.0, week.1).await?;
    assert_eq!(percents, [json!(90), json!(97.5), json!(87.5)]);
    assert_eq!(answer["serviceHours"], stored("UTC", &OFFICE)?);
    assert_eq!(answer["serviceHoursTimezone"], json!("UTC"));
    assert!(
        answer.get("serviceHoursExceptHolidays").is_none(),
        "{answer}"
    );
    let (percents, _) = shop.uptime("17 00:00", week.1).await?;
    assert_eq!(percents, [Value::Null, Value::Null, Value::Null]);

    // Closed on Wednesday, 32 hours are left.
    let calendar = shop.wednesday_off().await?;
    shop.measured_in(&OFFICE, Some(&calendar)).await?;
    let (percents, answer) = shop.uptime(week.0, week.1).await?;
    assert_eq!(percents, [json!(100), json!(96.87), json!(96.87)]);
    assert_eq!(answer["serviceHoursExceptHolidays"], json!(true));
    assert!(!answer.to_string().contains(&calendar), "{answer}");
    Ok(())
}

/// A day the shop is closed on is no day it was up, nor one it was down: its service hours are
/// none. Of a day before anything was recorded nothing is known, whatever its hours.
#[tokio::test]
async fn a_closed_day_of_the_history_has_no_service_hours() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = ShopPage::new(pool).await?;
    let (settings, around_the_clock) = shop.overview().await?;
    for days in &around_the_clock {
        assert!(days.get("serviceSeconds").is_none(), "{days}");
    }
    let told = |settings: &Value| {
        let settings = settings.as_object();
        let names = settings.into_iter().flat_map(|settings| settings.keys());
        let of_hours = names.filter(|name| name.starts_with("serviceHours"));
        of_hours.cloned().collect::<Vec<String>>()
    };
    assert_eq!(told(&settings), Vec::<String>::new());

    let calendar = shop.wednesday_off().await?;
    shop.measured_in(&OFFICE, Some(&calendar)).await?;
    let (settings, days) = shop.overview().await?;
    let of_hours = [
        "serviceHours",
        "serviceHoursExceptHolidays",
        "serviceHoursTimezone",
    ];
    assert_eq!(told(&settings), of_hours);
    assert_eq!(settings["serviceHours"], stored("UTC", &OFFICE)?);

    let day_of = |days: &[Value], date: &str| -> TestResult<Value> {
        let starts_at = json!(format!("2046-{date}T00:00:00.000Z"));
        let day = days.iter().find(|day| day["bucketStart"] == starts_at);
        Ok(day.ok_or_else(|| format!("no {date}"))?.clone())
    };
    let hours_in = |day: &Value, status: &str| {
        let statuses = day["statusDurations"].as_array().into_iter().flatten();
        let seconds = statuses
            .filter(|entry| entry["monitorStatusId"] == status)
            .filter_map(|entry| entry["seconds"].as_f64());
        seconds.sum::<f64>() / 3_600.0
    };
    let (up, down) = (&shop.page.operational, &shop.page.offline);
    for (date, all_day, in_service) in [
        // Down from closing time on, which costs the day nothing.
        ("03-12", (17.0, 7.0), Some((8.0, 0.0))),
        // Down until it opened.
        ("03-13", (15.0, 9.0), Some((8.0, 0.0))),
        // The holiday, on which four hours were down, and a Saturday that was down all day.
        ("03-14", (20.0, 4.0), Some((0.0, 0.0))),
        ("03-17", (0.0, 24.0), Some((0.0, 0.0))),
        ("03-18", (24.0, 0.0), Some((0.0, 0.0))),
        // Today, an hour before it opens.
        ("03-19", (8.0, 0.0), Some((0.0, 0.0))),
        // A Tuesday, on which nothing was measured yet.
        ("02-20", (0.0, 0.0), None),
    ] {
        let day = day_of(&around_the_clock, date)?;
        assert_eq!((hours_in(&day, up), hours_in(&day, down)), all_day, "{day}");
        let day = day_of(&days, date)?;
        let counted = (hours_in(&day, up), hours_in(&day, down));
        assert_eq!(counted, in_service.unwrap_or_default(), "{day}");
        let service = in_service.map(|(up, down)| json!((up + down) * 3_600.0));
        let told = day.get("serviceSeconds").and_then(Value::as_f64);
        assert_eq!(told, service.as_ref().and_then(Value::as_f64), "{day}");
        assert_eq!(
            day["coveredSeconds"].as_f64(),
            Some((counted.0 + counted.1) * 3_600.0)
        );
    }
    Ok(())
}

/// The days of a page's history are its reader's own, but for a page with service hours: a day it
/// is closed on is one day for every reader, wherever they are.
#[tokio::test]
async fn the_days_of_a_page_with_service_hours_are_those_of_their_time_zone() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = ShopPage::new(pool).await?;
    let zones = |overview: &Value| {
        ["uptimeDailyAggregate", "monitorGroupUptimeDailyAggregate"]
            .map(|days| overview[days]["timezone"].clone())
    };
    let readers = ["Pacific/Auckland", "America/Detroit", "UTC"];
    for reader in readers {
        let overview = shop.overview_in(reader).await?;
        assert_eq!(zones(&overview), [json!(reader), json!(reader)]);
    }

    shop.measured_on("America/Detroit", &OFFICE, None).await?;
    let mut drawn = Vec::new();
    for reader in readers {
        let overview = shop.overview_in(reader).await?;
        let detroit = json!("America/Detroit");
        assert_eq!(zones(&overview), [detroit.clone(), detroit], "{reader}");
        drawn.push(shop.days_of_the_shop(&overview)?);
    }
    assert!(drawn.iter().all(|days| *days == drawn[0]), "{drawn:?}");

    // Detroit's Saturday the 17th, all of it, and its Friday, open from nine to five.
    for (starts_at, hours) in [
        ("2046-03-17T04:00:00.000Z", 0),
        ("2046-03-16T04:00:00.000Z", 8),
    ] {
        let day = drawn[0].iter().find(|day| day["bucketStart"] == starts_at);
        let day = day.ok_or_else(|| format!("no {starts_at}"))?;
        assert_eq!(day["daySeconds"].as_f64(), Some(86_400.0), "{day}");
        assert_eq!(
            day["serviceSeconds"].as_f64(),
            Some(f64::from(hours) * 3_600.0)
        );
    }
    Ok(())
}

/// A page measured in every hour of the week draws and tells what one without service hours does.
#[tokio::test]
async fn service_hours_that_never_close_change_no_figure_of_a_page() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = ShopPage::new(pool).await?;
    let ranges = [("12 00:00", "19 00:00"), ("14 11:22", "15 17:33")];
    let mut expected = Vec::new();
    for (start, end) in ranges {
        expected.push(shop.uptime(start, end).await?.0);
    }
    let (_, expected_days) = shop.overview().await?;

    let days = [
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
    ];
    let next = days.iter().cycle().skip(1);
    let whole_days: Vec<Window> = days
        .iter()
        .zip(next)
        .map(|(day, next)| (*day, "00:00", *next, "00:00"))
        .collect();
    shop.measured_in(&whole_days, None).await?;
    for ((start, end), expected) in ranges.into_iter().zip(expected) {
        assert_eq!(shop.uptime(start, end).await?.0, expected, "{start}");
    }
    let (_, mut days) = shop.overview().await?;
    for day in &mut days {
        let service = day
            .as_object_mut()
            .and_then(|day| day.remove("serviceSeconds"));
        if let Some(service) = service {
            assert_eq!(service, day["daySeconds"], "{day}");
        }
    }
    assert_eq!(days, expected_days);
    Ok(())
}
