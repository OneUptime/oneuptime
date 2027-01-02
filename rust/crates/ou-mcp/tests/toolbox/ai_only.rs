//! What Ask AI and an investigation are told of OneUptime's own records: which monitors are down,
//! what is on a status page, who is in a team, what stands around a cloud resource. A person of
//! project A asks, OneUptime in a run of its own there, and OneUptime itself; project B has
//! records of the same kinds, which none of them is told of.

use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{InteractionProps, UserPermission};
use ou_mcp::{SharedToolReads, StatusPageAddresses};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::harness::{
    insert_row, iso, TestResult, CHECKOUT, PROJECT_A, PROJECT_B, STOREFRONT_LABEL, USER,
};
use crate::resources::make;
use crate::responses::id;
use crate::shared_reads::{a_run_about, member, person, AnyResult, Server};
use crate::shared_telemetry::fields;
use crate::shown::shown;

fn askers() -> AnyResult<[InteractionProps; 3]> {
    Ok([member(), a_run_about(&[])?, InteractionProps::root()])
}

/// Someone who may read the records that carry the label `storefront`, and no others.
fn storefront_member() -> InteractionProps {
    person(vec![
        UserPermission::allow("ProjectMember").with_labels([STOREFRONT_LABEL])
    ])
}

pub(crate) async fn run(pool: &PgPool, sql: String) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(pool)
        .await?;
    Ok(())
}

/// Joins two records in the table of their many-to-many relation, each by its column.
async fn join(pool: &PgPool, table: &str, one: (&str, &str), other: (&str, &str)) -> TestResult {
    let ((key, id), (other_key, other_id)) = (one, other);
    run(
        pool,
        format!(r#"INSERT INTO "{table}" ("{key}", "{other_key}") VALUES ('{id}', '{other_id}');"#),
    )
    .await
}

/// A monitor that is checked every minute, and since when it has been.
fn monitor(name: &str, status: &str, measured: Option<DateTime<Utc>>) -> Value {
    json!({
        "name": name, "monitorType": "Website", "currentMonitorStatusId": status,
        "monitoringInterval": "* * * * *", "firstMeasuredAt": measured.map(iso),
    })
}

/// `fields` and `more` in one.
fn and(mut fields: Value, more: Value) -> Value {
    if let (Some(fields), Some(more)) = (fields.as_object_mut(), more.as_object()) {
        fields.extend(more.clone());
    }
    fields
}

/// The status every monitor of project A is made with.
async fn operational(pool: &PgPool) -> AnyResult<String> {
    run(
        pool,
        r#"UPDATE "MonitorStatus" SET "isOperationalState" = TRUE;"#.to_owned(),
    )
    .await?;
    Ok(id("operational"))
}

#[tokio::test]
async fn the_monitors_that_are_down_are_those_that_are_checked() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    let pool = &server.pool;
    let now = Utc::now();
    let up = operational(pool).await?;
    let status = |name: &str, priority: i32| {
        json!({
            "name": name, "color": "#000000", "priority": priority,
            "isOfflineState": name == "Offline",
        })
    };
    let degraded = make(pool, "MonitorStatus", PROJECT_A, status("Degraded", 2)).await?;
    let offline = make(pool, "MonitorStatus", PROJECT_A, status("Offline", 3)).await?;
    let their_offline = make(pool, "MonitorStatus", PROJECT_B, status("Offline", 3)).await?;
    let search = make(
        pool,
        "Monitor",
        PROJECT_A,
        monitor("Search API", &offline, Some(now)),
    )
    .await?;
    for (project, fields) in [
        (PROJECT_A, monitor("Payments API", &degraded, Some(now))),
        (
            PROJECT_A,
            and(
                monitor("Old job", &offline, Some(now)),
                json!({ "disableActiveMonitoring": true }),
            ),
        ),
        (
            PROJECT_A,
            and(
                monitor("Gone", &offline, Some(now)),
                json!({ "isArchived": true }),
            ),
        ),
        (PROJECT_B, monitor("Theirs", &their_offline, Some(now))),
    ] {
        make(pool, "Monitor", project, fields).await?;
    }
    let owner = json!({ "monitorId": search, "userId": USER });
    make(pool, "MonitorOwnerUser", PROJECT_A, owner).await?;
    let (went_up, went_down) = (now - Duration::hours(1), now - Duration::minutes(5));
    for (status, at) in [(&up, went_up), (&offline, went_down)] {
        make(
            pool,
            "MonitorStatusTimeline",
            PROJECT_A,
            json!({ "monitorId": search, "monitorStatusId": status, "createdAt": iso(at) }),
        )
        .await?;
    }

    for props in askers()? {
        let told = |arguments: Value| server.told(&props, "query_monitors", arguments);
        // Which are down: neither the one that is archived nor the one nobody checks.
        let down = told(json!({ "problemsOnly": true })).await?;
        assert!(
            down.starts_with("Monitors with problems (2 found)\n"),
            "{down}"
        );
        assert_eq!(fields(&down, "name"), ["Search API", "Payments API"]);
        let next = told(json!({ "problemsOnly": true, "limit": 1, "skip": 1 })).await?;
        assert!(
            next.starts_with(
                "Monitors with problems (1 of 2)\nShowing rows 2\u{2013}2 of 2 total."
            ),
            "{next}"
        );
        assert_eq!(fields(&next, "name"), ["Search API"]);
        // Which are degraded; a status there is none of is told with those there are.
        let degraded = told(json!({ "monitorStatusName": "degraded" })).await?;
        assert_eq!(fields(&degraded, "name"), ["Payments API"], "{degraded}");
        let unknown = told(json!({ "monitorStatusName": "Broken" })).await?;
        assert!(
            unknown.contains("No monitor status matches \"Broken\". Statuses in this project: Operational, Degraded, Offline."),
            "{unknown}"
        );
        // Whether the new one is up: nothing has checked it yet.
        let new = told(json!({ "monitorId": id("checkout monitor") })).await?;
        assert_eq!(fields(&new, "notCheckedYet"), ["Waiting for data"], "{new}");
        // When this one last went down, and whose it is.
        let one = told(json!({ "monitorId": search })).await?;
        assert_eq!(fields(&one, "currentStatus"), ["Offline"], "{one}");
        assert_eq!(fields(&one, "status"), ["Offline", "Operational"]);
        assert_eq!(fields(&one, "at"), [iso(went_down), iso(went_up)]);
        assert_eq!(fields(&one, "ownerUsers"), ["Ana Silva"]);
        let every = told(json!({})).await?;
        assert_eq!(
            fields(&every, "name"),
            ["Search API", "Payments API", "Checkout page", "Old job"],
            "{every}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_slo_is_told_with_its_rules_its_policy_and_its_monitors() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    let pool = &server.pool;
    let slo = |name: &str, status: &str| {
        json!({
            "name": name, "sliType": "Monitor Uptime", "targetPercentage": 99.9,
            "windowType": "Rolling", "windowDays": 30, "sloStatus": status,
            "deploymentsAllowed": status != "At Risk",
        })
    };
    let checkout = make(
        pool,
        "ServiceLevelObjective",
        PROJECT_A,
        slo("Checkout is up", "At Risk"),
    )
    .await?;
    make(
        pool,
        "ServiceLevelObjective",
        PROJECT_A,
        slo("Search is up", "Healthy"),
    )
    .await?;
    let theirs = make(
        pool,
        "ServiceLevelObjective",
        PROJECT_B,
        slo("Theirs", "At Risk"),
    )
    .await?;
    join(
        pool,
        "ServiceLevelObjectiveMonitor",
        ("serviceLevelObjectiveId", &checkout),
        ("monitorId", &id("checkout monitor")),
    )
    .await?;
    make(
        pool,
        "ServiceLevelObjectiveBurnRateRule",
        PROJECT_A,
        json!({
            "serviceLevelObjectiveId": checkout, "name": "Fast burn", "burnRateThreshold": 14.4,
            "longWindowInMinutes": 60, "shortWindowInMinutes": 5, "shouldCreateIncident": true,
        }),
    )
    .await?;
    make(
        pool,
        "ServiceLevelObjectiveErrorBudgetPolicyTier",
        PROJECT_A,
        json!({
            "serviceLevelObjectiveId": checkout, "name": "Freeze", "thresholdPercentage": 10,
            "whatWeDo": "Stop the releases", "freezesDeployments": true,
        }),
    )
    .await?;

    for props in askers()? {
        let told = |arguments: Value| server.told(&props, "query_slos", arguments);
        let at_risk = told(json!({ "sloStatus": "at risk" })).await?;
        assert!(at_risk.starts_with("At Risk SLOs (1 found)\n"), "{at_risk}");
        assert_eq!(fields(&at_risk, "name"), ["Checkout is up"]);
        assert_eq!(fields(&at_risk, "deploymentsAllowed"), ["false"]);
        assert_eq!(fields(&at_risk, "monitors"), ["Checkout page"]);
        let next = told(json!({ "limit": 1, "skip": 1 })).await?;
        assert!(
            next.contains("Showing rows 2\u{2013}2 of 2 total."),
            "{next}"
        );
        let unknown = told(json!({ "sloStatus": "Fine" })).await?;
        assert!(
            unknown.contains("sloStatus \"Fine\" is not a valid SLO status. Valid values: Healthy, At Risk, Budget Exhausted, Waiting, Misconfigured, Paused."),
            "{unknown}"
        );
        let one = told(json!({ "sloId": checkout })).await?;
        let kinds = fields(&one, "record");
        for kind in ["slo", "burnRateRule", "errorBudgetPolicyTier"] {
            assert!(kinds.contains(&kind), "no {kind} in {one}");
        }
        assert_eq!(fields(&one, "whatWeDo"), ["Stop the releases"]);
        assert_eq!(fields(&one, "burnRateThreshold"), ["14.4"]);
        let theirs = told(json!({ "sloId": theirs })).await?;
        assert!(fields(&theirs, "name").is_empty(), "{theirs}");
    }
    Ok(())
}

#[tokio::test]
async fn early_warnings_are_those_that_were_last_seen_in_the_time_asked() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    let pool = &server.pool;
    let now = Utc::now();
    let (first, last) = (now - Duration::days(40), now - Duration::days(1));
    let insight = |title: &str, seen: DateTime<Utc>| {
        json!({
            "title": title, "insightType": "ExceptionSpike", "status": "Detected",
            "severity": "High", "fingerprint": title, "detailMarkdown": "The evidence.",
            "firstSeenAt": iso(first), "lastSeenAt": iso(seen),
        })
    };
    let more = json!({
        "telemetryServiceId": CHECKOUT, "serviceName": "checkout", "metricName": "cart.errors",
        "classification": "RealProblem", "triageSummaryMarkdown": "A deploy broke the cart.",
    });
    for (project, fields) in [
        (PROJECT_A, and(insight("Checkout errors rose", last), more)),
        (
            PROJECT_A,
            insight("Queue drifted", now - Duration::days(20)),
        ),
        (PROJECT_B, insight("Theirs", last)),
    ] {
        make(pool, "AIInsight", project, fields).await?;
    }

    for props in askers()? {
        let told = |arguments: Value| server.told(&props, "query_ai_insights", arguments);
        // Made weeks ago, and seen again yesterday.
        let week = told(json!({})).await?;
        assert!(
            week.starts_with("AI insights, last 7d (1 found)\n"),
            "{week}"
        );
        for (field, value) in [
            ("title", "Checkout errors rose".to_owned()),
            ("firstSeenAt", iso(first)),
            ("lastSeenAt", iso(last)),
            ("metricName", "cart.errors".to_owned()),
            ("classification", "RealProblem".to_owned()),
            ("triageSummary", "A deploy broke the cart.".to_owned()),
        ] {
            assert_eq!(fields(&week, field), [value], "{week}");
        }
        let month = told(json!({ "lookbackDays": 30, "limit": 1, "skip": 1 })).await?;
        assert!(
            month.starts_with(
                "AI insights, last 30d (2 found)\nShowing rows 2\u{2013}2 of 2 total."
            ),
            "{month}"
        );
        assert_eq!(fields(&month, "title"), ["Queue drifted"]);
        let unknown = told(json!({ "status": "Open" })).await?;
        assert!(
            unknown.contains(
                "Valid statuses: Detected, ActionRequired, FixOpened, Resolved, Dismissed."
            ),
            "{unknown}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_probe_is_told_with_when_it_was_last_alive_and_how_much_it_checks() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    let pool = &server.pool;
    let now = Utc::now();
    let probe = |name: &str, alive: DateTime<Utc>| {
        json!({
            "name": name, "key": format!("{name} secret"), "probeVersion": "1.2.3",
            "lastAlive": iso(alive),
        })
    };
    let went_quiet = now - Duration::minutes(90);
    let office = make(pool, "Probe", PROJECT_A, probe("Office", now)).await?;
    let warehouse = make(pool, "Probe", PROJECT_A, probe("Warehouse", went_quiet)).await?;
    // Another project's probe is its own, whatever it is marked as.
    for (name, is_marked) in [("Theirs", false), ("Marked", true)] {
        let fields = and(probe(name, now), json!({ "isGlobalProbe": is_marked }));
        make(pool, "Probe", PROJECT_B, fields).await?;
    }
    // One the installation runs for every project: it is in none.
    let frankfurt = id("frankfurt");
    insert_row(
        pool,
        "Probe",
        and(
            probe("Frankfurt", now),
            json!({ "_id": frankfurt, "version": 1, "isGlobalProbe": true }),
        ),
    )
    .await?;
    let status = json!({ "name": "Up", "color": "#000000", "priority": 1 });
    let their_status = make(pool, "MonitorStatus", PROJECT_B, status).await?;
    let their_monitor = make(
        pool,
        "Monitor",
        PROJECT_B,
        monitor("Theirs", &their_status, Some(now)),
    )
    .await?;
    let checkout = id("checkout monitor");
    for (project, probe, monitor, is_enabled) in [
        (PROJECT_A, &office, &checkout, true),
        // Set up on it, and switched off there.
        (PROJECT_A, &warehouse, &checkout, false),
        (PROJECT_A, &frankfurt, &checkout, true),
        (PROJECT_B, &frankfurt, &their_monitor, true),
    ] {
        make(
            pool,
            "MonitorProbe",
            project,
            json!({ "probeId": probe, "monitorId": monitor, "isEnabled": is_enabled }),
        )
        .await?;
    }

    for props in askers()? {
        let told = |arguments: Value| server.told(&props, "query_probes", arguments);
        let all = told(json!({})).await?;
        assert!(
            all.starts_with("Probes (3 found, 1 disconnected)\n"),
            "{all}"
        );
        // The project's own first, then the installation's.
        for (field, wanted) in [
            ("name", ["Office", "Warehouse", "Frankfurt"]),
            ("status", ["connected", "disconnected", "connected"]),
            ("monitorsServed", ["1", "0", "1"]),
            ("isGlobalProbe", ["false", "false", "true"]),
        ] {
            assert_eq!(fields(&all, field), wanted, "{all}");
        }
        assert_eq!(fields(&all, "lastAlive")[1], iso(went_quiet));
        assert_eq!(fields(&all, "minutesSinceLastAlive")[1], "90");
        assert!(!all.contains("secret"), "{all}");
        // A page goes on where the last one ended, from the project's to the installation's.
        let next = told(json!({ "limit": 2, "skip": 1 })).await?;
        assert_eq!(fields(&next, "name"), ["Warehouse", "Frankfurt"], "{next}");
        assert!(
            next.contains("Showing rows 2\u{2013}3 of 3 total."),
            "{next}"
        );
        let last = told(json!({ "limit": 2, "skip": 2 })).await?;
        assert_eq!(fields(&last, "name"), ["Frankfurt"], "{last}");
        let own = told(json!({ "includeGlobalProbes": false })).await?;
        assert!(
            own.starts_with("Probes (2 found, 1 disconnected)\n"),
            "{own}"
        );
    }

    let table = shown(&server, "query_probes", json!({})).await?;
    assert_eq!(table["title"], "Probes (3)");
    let warehouse = &table["data"]["rows"][1];
    assert_eq!(
        *warehouse,
        json!({
            "name": "Warehouse", "status": "Disconnected", "lastAlive": iso(went_quiet),
            "probeVersion": "1.2.3", "monitorsServed": 0, "isGlobalProbe": "No",
        })
    );
    let cell = |status: &str, is_global: &str| json!({ "status": { "term": status }, "isGlobalProbe": { "term": is_global } });
    assert_eq!(
        table["data"]["tableWords"],
        json!({
            "title": {
                "template": "Probes ({{count}})", "values": { "count": { "figure": 3 } },
            },
            "description": {
                "template": "Disconnected = no heartbeat in the last {{minutes}} minutes",
                "values": { "minutes": { "figure": 3 } },
            },
            "cells": [
                cell("Connected", "No"), cell("Disconnected", "No"), cell("Connected", "Yes"),
            ],
        })
    );
    Ok(())
}

/// The status pages of project A - one with a domain of its own, a private one and an archived
/// one - and one of project B: their ids by name.
async fn seed_pages(pool: &PgPool) -> TestResult {
    let page = |name: &str, more: Value| {
        let fields = json!({ "_id": id(name), "name": name, "pageTitle": format!("{name} today") });
        and(fields, more)
    };
    for (project, fields) in [
        (
            PROJECT_A,
            page(
                "Shop status",
                json!({ "description": "What customers see" }),
            ),
        ),
        (
            PROJECT_A,
            page("Internal", json!({ "isPublicStatusPage": false })),
        ),
        (PROJECT_A, page("Old page", json!({ "isArchived": true }))),
        (PROJECT_B, page("Their page", json!({}))),
    ] {
        make(pool, "StatusPage", project, fields).await?;
    }
    let domain = make(
        pool,
        "Domain",
        PROJECT_A,
        json!({ "domain": "example.com", "domainVerificationText": "seen", "isVerified": true }),
    )
    .await?;
    // It opens at both, and is named by the one it was given last (#18866).
    for (subdomain, days) in [("old", 2), ("status", 1)] {
        make(
            pool,
            "StatusPageDomain",
            PROJECT_A,
            json!({
                "statusPageId": id("Shop status"), "domainId": domain, "subdomain": subdomain,
                "fullDomain": format!("{subdomain}.example.com"),
                "cnameVerificationToken": subdomain, "isCnameVerified": true,
                "isSslProvisioned": true, "createdAt": iso(Utc::now() - Duration::days(days)),
            }),
        )
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_status_page_is_told_with_what_is_on_it_and_where_it_is() -> TestResult {
    let mut server = ou_testkit::or_skip!(Server::new().await?);
    server.reads = SharedToolReads::default().with_status_pages(StatusPageAddresses::new(
        "https://oneuptime.example.com",
        false,
    ));
    let pool = &server.pool;
    let now = Utc::now();
    seed_pages(pool).await?;
    let page = id("Shop status");
    let up = operational(pool).await?;
    let search = make(
        pool,
        "Monitor",
        PROJECT_A,
        monitor("Search API", &up, Some(now)),
    )
    .await?;
    let job = make(
        pool,
        "Monitor",
        PROJECT_A,
        and(
            monitor("Nightly job", &up, Some(now)),
            json!({ "disableActiveMonitoring": true }),
        ),
    )
    .await?;
    let gone = make(
        pool,
        "Monitor",
        PROJECT_A,
        and(
            monitor("Gone", &up, Some(now)),
            json!({ "isArchived": true }),
        ),
    )
    .await?;
    let group = make(pool, "MonitorGroup", PROJECT_A, json!({ "name": "Shop" })).await?;
    make(
        pool,
        "MonitorGroupResource",
        PROJECT_A,
        json!({ "monitorGroupId": group, "monitorId": search }),
    )
    .await?;
    let checkout = id("checkout monitor");
    for (order, name, behind, id) in [
        (1, "Search", "monitorId", &search),
        (2, "Reports", "monitorId", &job),
        (3, "Checkout page", "monitorId", &checkout),
        (4, "Everything", "monitorGroupId", &group),
        // Whoever opens the page does not see it.
        (5, "Fax", "monitorId", &gone),
    ] {
        let mut fields = json!({ "statusPageId": page, "displayName": name, "order": order });
        fields[behind] = json!(id);
        make(pool, "StatusPageResource", PROJECT_A, fields).await?;
    }
    for (who, is_confirmed, is_gone) in [
        ("ada@example.com", true, false),
        ("ben@example.com", true, false),
        ("cleo@example.com", false, false),
        ("dan@example.com", true, true),
    ] {
        make(
            pool,
            "StatusPageSubscriber",
            PROJECT_A,
            json!({
                "statusPageId": page, "subscriberEmail": who,
                "isSubscriptionConfirmed": is_confirmed, "isUnsubscribed": is_gone,
            }),
        )
        .await?;
    }

    for props in askers()? {
        let told = |arguments: Value| server.told(&props, "query_status_pages", arguments);
        let all = told(json!({})).await?;
        assert!(all.starts_with("Status pages (2 total)\n"), "{all}");
        for (field, wanted) in [
            ("name", ["Internal".to_owned(), "Shop status".to_owned()]),
            ("visibility", ["Private".to_owned(), "Public".to_owned()]),
            (
                "publicUrl",
                [
                    format!(
                        "https://oneuptime.example.com/status-page/{}",
                        id("Internal")
                    ),
                    "https://status.example.com".to_owned(),
                ],
            ),
        ] {
            assert_eq!(fields(&all, field), wanted, "{all}");
        }
        let next = told(json!({ "limit": 1, "skip": 1 })).await?;
        assert_eq!(fields(&next, "name"), ["Shop status"], "{next}");
        assert!(
            next.contains("Showing rows 2\u{2013}2 of 2 total."),
            "{next}"
        );

        let one = told(json!({ "statusPageId": page })).await?;
        assert!(one.starts_with("Status page \"Shop status\"\n"), "{one}");
        for (field, wanted) in [
            ("pageTitle", "Shop status today"),
            ("publicUrl", "https://status.example.com"),
            (
                "resourcesShown",
                "Search (monitor: Search API), Reports (monitor: Nightly job) - not monitored, Checkout page - not monitored yet, Everything (monitor group: Shop)",
            ),
            ("resourceCount", "4"),
            // Whoever confirmed, and has not left since.
            ("activeSubscriberCount", "2"),
        ] {
            assert_eq!(fields(&one, field), [wanted], "{one}");
        }
        assert!(!one.contains("@example.com"), "{one}");
        let old = told(json!({ "statusPageId": id("Old page") })).await?;
        assert!(old.contains("This status page is archived"), "{old}");
        let theirs = told(json!({ "statusPageId": id("Their page") })).await?;
        assert!(fields(&theirs, "name").is_empty(), "{theirs}");
    }

    // Whoever may open the pages and nothing of theirs gets the rest, and is told so.
    let visitor = person(vec![UserPermission::allow("ReadProjectStatusPage")]);
    let one = server
        .told(
            &visitor,
            "query_status_pages",
            json!({ "statusPageId": page }),
        )
        .await?;
    assert!(
        one.contains("Left out, because this reader has no permission to read them: what is on the page, subscribers."),
        "{one}"
    );
    assert_eq!(fields(&one, "name"), ["Shop status"]);
    assert!(fields(&one, "activeSubscriberCount").is_empty(), "{one}");

    let table = shown(&server, "query_status_pages", json!({})).await?;
    assert_eq!(table["title"], "Status pages (2)");
    assert_eq!(
        table["data"]["rows"][1],
        json!({
            "name": "Shop status", "description": "What customers see", "visibility": "Public",
            "publicUrl": "https://status.example.com",
        })
    );
    assert_eq!(
        table["data"]["tableWords"]["cells"],
        json!([{ "visibility": { "term": "Private" } }, { "visibility": { "term": "Public" } }])
    );
    // One page is a card, its resources in words.
    let card = shown(
        &server,
        "query_status_pages",
        json!({ "statusPageId": page }),
    )
    .await?;
    assert_eq!(
        (&card["type"], &card["title"], &card["data"]["subheading"]),
        (
            &json!("ResourceCard"),
            &json!("Status page: Shop status"),
            &json!("What customers see")
        )
    );
    assert_eq!(
        card["data"]["fields"],
        json!([
            { "label": "Visibility", "value": "Public" },
            { "label": "Public URL", "value": "https://status.example.com" },
            {
                "label": "Resources shown",
                "value": "4: Search (monitor: Search API), Reports (monitor: Nightly job) - not monitored, Checkout page, Everything (monitor group: Shop)",
            },
            { "label": "Active subscribers", "value": "2" },
        ])
    );
    let of_monitor = |name: &str, monitor: &str| json!({ "template": "{{name}} (monitor: {{monitor}})", "values": { "name": name, "monitor": monitor } });
    let resources = json!([
        of_monitor("Search", "Search API"),
        {
            "template": "{{resource}} - not monitored",
            "values": { "resource": { "list": [of_monitor("Reports", "Nightly job")] } },
        },
        { "template": "{{name}}", "values": { "name": "Checkout page" } },
        {
            "template": "{{name}} (monitor group: {{group}})",
            "values": { "name": "Everything", "group": "Shop" },
        },
    ]);
    assert_eq!(
        card["data"]["words"]["facts"][2],
        json!({
            "label": { "term": "Resources shown" },
            "value": {
                "template": "{{count}}: {{items}}",
                "values": { "count": { "figure": 4 }, "items": { "list": resources } },
            },
        })
    );
    let old = shown(
        &server,
        "query_status_pages",
        json!({ "statusPageId": id("Old page") }),
    )
    .await?;
    let old = &old["data"]["words"]["facts"];
    assert_eq!(
        old[1],
        json!({
            "label": { "term": "Archived" }, "value": { "term": "Yes - offline, sends nothing" },
        })
    );
    // Nothing is on it.
    assert_eq!(
        old[3],
        json!({ "label": { "term": "Resources shown" }, "value": { "figure": 0 } })
    );
    Ok(())
}

#[tokio::test]
async fn announcements_are_told_by_when_they_were_shown_and_where() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    let pool = &server.pool;
    let now = Utc::now();
    seed_pages(pool).await?;
    for (project, title, page, days) in [
        (PROJECT_A, "New search", "Shop status", 2),
        (PROJECT_A, "Desk moves", "Internal", 3),
        (PROJECT_A, "Summer sale", "Shop status", 40),
        // It is announced tomorrow.
        (PROJECT_A, "Winter sale", "Shop status", -1),
        (PROJECT_B, "Theirs", "Their page", 2),
    ] {
        let announcement = make(
            pool,
            "StatusPageAnnouncement",
            project,
            json!({
                "title": title, "description": "Read more on the page.",
                "showAnnouncementAt": iso(now - Duration::days(days)),
            }),
        )
        .await?;
        join(
            pool,
            "AnnouncementStatusPage",
            ("announcementId", &announcement),
            ("statusPageId", &id(page)),
        )
        .await?;
    }

    for props in askers()? {
        let told =
            |arguments: Value| server.told(&props, "query_status_page_announcements", arguments);
        let month = told(json!({})).await?;
        assert!(
            month.starts_with("Status page announcements, last 30d (2 total)\n"),
            "{month}"
        );
        assert_eq!(fields(&month, "title"), ["New search", "Desk moves"]);
        assert_eq!(fields(&month, "statusPages"), ["Shop status", "Internal"]);
        assert_eq!(
            fields(&month, "showAnnouncementAt")[0],
            iso(now - Duration::days(2))
        );
        let quarter = json!({ "statusPageId": id("Shop status"), "withinDays": 90, "skip": 1 });
        let quarter = told(quarter).await?;
        assert_eq!(fields(&quarter, "title"), ["Summer sale"], "{quarter}");
        assert!(
            quarter.contains("Showing rows 2\u{2013}2 of 2 total."),
            "{quarter}"
        );
        let theirs = told(json!({ "statusPageId": id("Their page") })).await?;
        assert!(fields(&theirs, "title").is_empty(), "{theirs}");
    }

    let table = shown(&server, "query_status_page_announcements", json!({})).await?;
    assert_eq!(
        (&table["title"], &table["description"]),
        (
            &json!("Status page announcements (2)"),
            &json!("Shown in the last 30d")
        )
    );
    // One that ends at no time has no such cell.
    assert_eq!(
        table["data"]["rows"][0],
        json!({
            "title": "New search", "showAnnouncementAt": iso(now - Duration::days(2)),
            "statusPages": "Shop status",
        })
    );
    Ok(())
}

#[tokio::test]
async fn maintenance_is_told_thirty_days_back_and_ahead() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    let pool = &server.pool;
    let now = Utc::now();
    let state = json!({ "name": "Scheduled", "color": "#000000", "order": 1 });
    let ours = make(pool, "ScheduledMaintenanceState", PROJECT_A, state.clone()).await?;
    let theirs = make(pool, "ScheduledMaintenanceState", PROJECT_B, state).await?;
    let upgrade = id("Database upgrade");
    let events = [
        (PROJECT_A, &ours, "Database upgrade", 2, 3),
        (PROJECT_A, &ours, "Certificate renewal", -11, -10),
        // On since before the time asked for.
        (PROJECT_A, &ours, "Move to the new site", -45, 5),
        (PROJECT_A, &ours, "Last year's upgrade", -101, -100),
        (PROJECT_A, &ours, "Spring cleaning", 100, 101),
        (PROJECT_B, &theirs, "Theirs", 2, 3),
    ];
    for (number, (project, state, title, starts, ends)) in (7..).zip(events) {
        make(
            pool,
            "ScheduledMaintenance",
            project,
            json!({
                "_id": id(title), "title": title, "description": "Checkout is read-only.",
                "currentScheduledMaintenanceStateId": state, "scheduledMaintenanceNumber": number,
                "startsAt": iso(now + Duration::days(starts)),
                "endsAt": iso(now + Duration::days(ends)),
            }),
        )
        .await?;
    }
    join(
        pool,
        "ScheduledMaintenanceMonitor",
        ("scheduledMaintenanceId", &upgrade),
        ("monitorId", &id("checkout monitor")),
    )
    .await?;

    for props in askers()? {
        let told = |arguments: Value| server.told(&props, "query_scheduled_maintenance", arguments);
        let near = told(json!({})).await?;
        assert!(
            near.starts_with("Scheduled maintenance, -30d/+30d (3 found)\n"),
            "{near}"
        );
        assert_eq!(
            fields(&near, "title"),
            [
                "Database upgrade",
                "Certificate renewal",
                "Move to the new site"
            ]
        );
        assert_eq!(fields(&near, "affectedMonitors"), ["Checkout page"]);
        let coming = told(json!({ "pastDays": 0 })).await?;
        assert_eq!(
            fields(&coming, "title"),
            ["Database upgrade", "Move to the new site"],
            "{coming}"
        );
        let year = told(json!({
            "pastDays": 365, "upcomingDays": 365, "limit": 1, "skip": 4,
        }))
        .await?;
        assert!(
            year.starts_with(
                "Scheduled maintenance, -365d/+365d (5 found)\nShowing rows 5\u{2013}5 of 5 total."
            ),
            "{year}"
        );
        assert_eq!(fields(&year, "title"), ["Last year's upgrade"]);
        let one = told(json!({ "scheduledMaintenanceId": upgrade })).await?;
        assert!(one.starts_with("Maintenance event #7\n"), "{one}");
        for (field, wanted) in [
            ("title", "Database upgrade"),
            ("description", "Checkout is read-only."),
            ("state", "Scheduled"),
            ("affectedMonitors", "Checkout page"),
        ] {
            assert_eq!(fields(&one, field), [wanted], "{one}");
        }
        let theirs = told(json!({ "scheduledMaintenanceId": id("Theirs") })).await?;
        assert!(fields(&theirs, "title").is_empty(), "{theirs}");
    }

    let table = shown(&server, "query_scheduled_maintenance", json!({})).await?;
    let (starts, ends) = (iso(now + Duration::days(2)), iso(now + Duration::days(3)));
    assert_eq!(
        (&table["title"], &table["description"]),
        (
            &json!("Scheduled maintenance (3)"),
            &json!("Windows overlapping the last 30d and next 30d")
        )
    );
    assert_eq!(
        table["data"]["rows"][0],
        json!({
            "scheduledMaintenanceNumber": 7, "title": "Database upgrade", "state": "Scheduled",
            "startsAt": starts, "endsAt": ends,
        })
    );
    let one = shown(
        &server,
        "query_scheduled_maintenance",
        json!({ "scheduledMaintenanceId": upgrade }),
    )
    .await?;
    assert_eq!(one["title"], "Maintenance event #7");
    assert_eq!(
        one["data"]["rows"],
        json!([{
            "title": "Database upgrade", "state": "Scheduled", "startsAt": starts,
            "endsAt": ends, "affectedMonitors": "Checkout page",
        }])
    );
    Ok(())
}

#[tokio::test]
async fn a_team_is_told_with_those_who_have_not_answered_yet() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    let pool = &server.pool;
    let now = Utc::now();
    let bo = id("bo");
    insert_row(
        pool,
        "User",
        json!({ "_id": bo, "version": 1, "name": "Bo Larsson", "email": "bo@example.com" }),
    )
    .await?;
    let payments = id("payments team");
    let fleet = make(pool, "Team", PROJECT_A, json!({ "name": "Fleet" })).await?;
    let nobody = make(
        pool,
        "Team",
        PROJECT_A,
        json!({ "name": "Night shift", "description": "From ten to six" }),
    )
    .await?;
    let theirs = make(pool, "Team", PROJECT_B, json!({ "name": "Theirs" })).await?;
    for (project, team, user, invited_as, minutes) in [
        (PROJECT_A, &payments, USER, None, 10),
        (PROJECT_A, &payments, bo.as_str(), Some("Bo Larsson"), 5),
        (PROJECT_A, &fleet, USER, None, 10),
        (PROJECT_B, &theirs, USER, None, 10),
    ] {
        make(
            pool,
            "TeamMember",
            project,
            json!({
                "teamId": team, "userId": user, "hasAcceptedInvitation": invited_as.is_none(),
                "inviteeName": invited_as,
                "createdAt": iso(now - Duration::minutes(minutes)),
            }),
        )
        .await?;
    }

    for props in askers()? {
        let told = |arguments: Value| server.told(&props, "query_teams", arguments);
        let teams = told(json!({})).await?;
        assert!(teams.starts_with("Teams (3 found)\n"), "{teams}");
        assert_eq!(fields(&teams, "name"), ["Fleet", "Night shift", "Payments"]);
        assert_eq!(fields(&teams, "memberCount"), ["1", "0", "2"]);
        let next = told(json!({ "limit": 1, "skip": 1 })).await?;
        assert!(
            next.starts_with("Teams (1 of 3)\nShowing rows 2\u{2013}2 of 3 total."),
            "{next}"
        );
        let one = told(json!({ "teamId": payments })).await?;
        assert!(one.starts_with("Team \"Payments\" (2 members)\n"), "{one}");
        assert_eq!(
            fields(&one, "name"),
            ["Payments", "Ana Silva", "Bo Larsson"],
            "{one}"
        );
        assert_eq!(
            fields(&one, "status"),
            ["member", "invited (not yet accepted)"]
        );
        assert!(!one.contains("@example.com"), "{one}");
        let theirs = told(json!({ "teamId": theirs })).await?;
        assert!(fields(&theirs, "name").is_empty(), "{theirs}");
    }

    let page = shown(&server, "query_teams", json!({ "limit": 2 })).await?;
    assert_eq!(
        (&page["title"], &page["description"]),
        (&json!("Teams (2)"), &json!("Showing 2 of 3 teams"))
    );
    assert_eq!(
        page["data"]["rows"][1],
        json!({ "name": "Night shift", "memberCount": 0, "description": "From ten to six" })
    );
    // The person who asks sees the addresses, which the model is not told.
    let team = shown(&server, "query_teams", json!({ "teamId": payments })).await?;
    assert_eq!(team["title"], "Team: Payments");
    assert_eq!(
        team["data"]["rows"][1],
        json!({
            "name": "Bo Larsson", "email": "bo@example.com",
            "status": "Invited (not yet accepted)",
        })
    );
    assert_eq!(
        team["data"]["tableWords"]["cells"],
        json!([
            { "status": { "term": "Member" } },
            { "status": { "term": "Invited (not yet accepted)" } },
        ])
    );
    let empty = shown(&server, "query_teams", json!({ "teamId": nobody })).await?;
    assert_eq!(
        empty,
        json!({
            "id": "",
            "type": "ResourceCard",
            "title": "Team",
            "data": {
                "resourceType": "Team",
                "heading": "Night shift",
                "subheading": "No members",
                "fields": [{ "label": "Description", "value": "From ten to six" }],
                "words": {
                    "kind": { "term": "Team" },
                    "line": [{ "template": "No members" }],
                    "facts": [{
                        "label": { "term": "Description" }, "value": "From ten to six",
                    }],
                },
                "origin": "Read",
            },
        })
    );
    Ok(())
}

const ACCOUNT: &str = "123456789012";

/// A resource of the account [`ACCOUNT`], named by its cloud as `kind`/`name`.
fn cloud_resource(name: &str, (kind, own_name): (&str, &str), relationships: Value) -> Value {
    let named = format!("arn:aws:ec2:eu-west-1:{ACCOUNT}:{kind}/{own_name}");
    json!({
        "name": name, "resourceIdentifier": named, "providerResourceId": named,
        "cloudProvider": "aws", "cloudAccountId": ACCOUNT, "cloudRegion": "eu-west-1",
        "cloudResourceType": format!("AWS::EC2::{kind}"), "cloudRelationships": relationships,
        "inventoriedAt": iso(Utc::now()),
    })
}

#[tokio::test]
async fn what_stands_around_a_cloud_resource_is_named_both_ways() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    let pool = &server.pool;
    let behind = json!([{
        "kind": "routes-to", "target": "i-0abc", "targetType": "AWS::EC2::Instance",
    }]);
    let web = make(
        pool,
        "CloudResource",
        PROJECT_A,
        and(
            cloud_resource(
                "web-1",
                ("Instance", "i-0abc"),
                json!([{ "kind": "protected-by", "target": "sg-0def" }]),
            ),
            json!({
                "cloudTags": { "owner": "shop" },
                "cloudProperties": { "size": "large", "disk": { "gb": 100 } },
            }),
        ),
    )
    .await?;
    for (project, resource) in [
        (
            PROJECT_A,
            cloud_resource("Web servers only", ("SecurityGroup", "sg-0def"), json!([])),
        ),
        (
            PROJECT_A,
            cloud_resource("Shop front", ("LoadBalancer", "lb-1"), behind.clone()),
        ),
        // The same account, connected to project B too.
        (
            PROJECT_B,
            cloud_resource("Their group", ("SecurityGroup", "sg-0def"), json!([])),
        ),
        (
            PROJECT_B,
            cloud_resource("Their front", ("LoadBalancer", "lb-2"), behind),
        ),
    ] {
        make(pool, "CloudResource", project, resource).await?;
    }
    let theirs = make(
        pool,
        "CloudResource",
        PROJECT_B,
        cloud_resource("Their server", ("Instance", "i-0abc"), json!([])),
    )
    .await?;
    let asked = json!({ "cloudResourceId": web });

    for props in askers()? {
        let one = server
            .told(&props, "query_cloud_resource", asked.clone())
            .await?;
        assert!(one.starts_with("web-1 (inventory)\n"), "{one}");
        for (field, wanted) in [
            ("relationship", ["Protected by", "Sends traffic to"]),
            ("direction", ["out", "in"]),
            ("other", ["Web servers only", "Shop front"]),
        ] {
            assert_eq!(fields(&one, field), wanted, "{one}");
        }
        for (field, wanted) in [("owner", "shop"), ("size", "large"), ("disk.gb", "100")] {
            assert_eq!(fields(&one, field), [wanted], "{one}");
        }
        // Another project's, and one there is none of.
        for id in [theirs.as_str(), "web-1"] {
            let refused = server
                .answer(
                    &props,
                    "query_cloud_resource",
                    json!({ "cloudResourceId": id }),
                )
                .await?;
            assert!(refused.is_err(), "{refused:?}");
        }
    }

    // Whoever may read this resource alone is told the name its cloud has for the other.
    join(
        pool,
        "CloudResourceLabel",
        ("cloudResourceId", &web),
        ("labelId", STOREFRONT_LABEL),
    )
    .await?;
    let one = server
        .told(&storefront_member(), "query_cloud_resource", asked)
        .await?;
    assert_eq!(fields(&one, "other"), ["sg-0def"], "{one}");
    assert!(fields(&one, "otherCloudResourceId").is_empty(), "{one}");
    Ok(())
}

/// However many stand behind a load balancer, those the answer tells of are told by name.
#[tokio::test]
async fn each_of_many_around_a_cloud_resource_is_told_by_its_name() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    let pool = &server.pool;
    // A name its cloud lets a person give, as long as some do, with what a pattern would read.
    let own_name = |at: usize| format!("web_*_{}-{at:02}", "shop_front".repeat(18));
    let behind: Vec<Value> = (0..60)
        .map(|at| json!({ "kind": "routes-to", "target": own_name(at) }))
        .collect();
    let front = cloud_resource("Shop front", ("LoadBalancer", "lb-1"), json!(behind));
    let front = make(pool, "CloudResource", PROJECT_A, front).await?;
    for at in 0..60 {
        let name = format!("Server {at:02}");
        let listed = and(
            cloud_resource(&name, ("Instance", &own_name(at)), json!([])),
            json!({ "resourceIdentifier": name }),
        );
        make(pool, "CloudResource", PROJECT_A, listed).await?;
    }
    for props in askers()? {
        let one = server
            .told(
                &props,
                "query_cloud_resource",
                json!({ "cloudResourceId": front }),
            )
            .await?;
        let named: Vec<String> = (0..40).map(|at| format!("Server {at:02}")).collect();
        assert_eq!(fields(&one, "other"), named, "{one}");
        assert!(
            one.contains("20 more relationships are not listed."),
            "{one}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_cloud_account_is_looked_for_among_all_of_them() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    let pool = &server.pool;
    let read_at = Utc::now() - Duration::hours(1);
    let account = |name: &str, number: usize, provider: &str| {
        json!({
            "name": name, "accountId": format!("{number:012}"), "provider": provider,
            "resourceCount": 1000 - number, "lastSeenAt": iso(read_at),
            "resourceSummary": {
                "regions": [{ "region": "eu-west-1", "count": 4 }],
                "types": [{ "type": "AWS::EC2::Instance", "count": 3 }],
            },
        })
    };
    for number in 0..30 {
        let provider = match number {
            0 => "gcp",
            _ => "aws",
        };
        let name = format!("team-{number}");
        make(
            pool,
            "CloudAccount",
            PROJECT_A,
            account(&name, number, provider),
        )
        .await?;
    }
    // It holds the least, so it is on the second page.
    for (project, name) in [(PROJECT_A, "prod-eu"), (PROJECT_B, "prod-eu of theirs")] {
        make(pool, "CloudAccount", project, account(name, 99, "aws")).await?;
    }

    for props in askers()? {
        let told = |arguments: Value| server.told(&props, "query_cloud_accounts", arguments);
        let first = told(json!({})).await?;
        assert!(
            first.contains("Showing rows 1\u{2013}25 of 31 total."),
            "{first}"
        );
        assert_eq!(fields(&first, "name")[..2], ["team-0", "team-1"]);
        let rest = told(json!({ "skip": 25 })).await?;
        assert_eq!(fields(&rest, "name").last(), Some(&"prod-eu"), "{rest}");
        for search in ["PROD-eu", "000000000099"] {
            let found = told(json!({ "search": search })).await?;
            assert_eq!(fields(&found, "name"), ["prod-eu"], "{found}");
            assert_eq!(fields(&found, "accountId"), ["000000000099"]);
            assert_eq!(fields(&found, "regions"), ["eu-west-1 (4)"]);
            assert_eq!(fields(&found, "topTypes"), ["EC2 Instance (3)"]);
            assert_eq!(fields(&found, "lastReadAt"), [iso(read_at)]);
        }
        let gcp = told(json!({ "provider": "GCP" })).await?;
        assert_eq!(fields(&gcp, "name"), ["team-0"], "{gcp}");
        let unknown = server
            .answer(
                &props,
                "query_cloud_accounts",
                json!({ "provider": "oracle" }),
            )
            .await?;
        assert_eq!(
            unknown.err().as_deref(),
            Some("provider \"oracle\" is not a cloud that is connected to OneUptime. Valid values: aws, azure, gcp.")
        );
    }
    Ok(())
}

#[tokio::test]
async fn whoever_may_not_read_a_record_is_not_told_of_it() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    seed_pages(&server.pool).await?;
    // Someone who reads incidents alone is refused each of these reads.
    let stranger = person(vec![UserPermission::allow("ReadProjectIncident")]);
    for tool in [
        "query_probes",
        "query_status_pages",
        "query_status_page_announcements",
        "query_scheduled_maintenance",
        "query_teams",
        "query_cloud_accounts",
    ] {
        let refused = server.answer(&stranger, tool, json!({})).await??;
        assert!(!refused.success, "{tool}: {refused:?}");
    }
    // Someone who reads what carries a label is told of that, and how much of it there is.
    join(
        &server.pool,
        "StatusPageLabel",
        ("statusPageId", &id("Internal")),
        ("labelId", STOREFRONT_LABEL),
    )
    .await?;
    let pages = server
        .told(&storefront_member(), "query_status_pages", json!({}))
        .await?;
    assert!(pages.starts_with("Status pages (1 total)\n"), "{pages}");
    assert_eq!(fields(&pages, "name"), ["Internal"]);
    Ok(())
}

#[tokio::test]
async fn a_status_page_with_more_than_fifty_resources_counts_all_non_archived_ones() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    let pool = &server.pool;
    let now = Utc::now();
    seed_pages(pool).await?;
    let page = id("Shop status");
    let up = operational(pool).await?;
    let live = make(
        pool,
        "Monitor",
        PROJECT_A,
        monitor("Live API", &up, Some(now)),
    )
    .await?;
    let gone = make(
        pool,
        "Monitor",
        PROJECT_A,
        and(
            monitor("Archived API", &up, Some(now)),
            json!({ "isArchived": true }),
        ),
    )
    .await?;

    // 52 live + 2 archived = 54 (>= MAX_RESOURCES=50), triggering count_as_oneuptime subtraction.
    for order in 1..=52 {
        make(
            pool,
            "StatusPageResource",
            PROJECT_A,
            json!({
                "statusPageId": page,
                "displayName": format!("Svc {order}"),
                "monitorId": live,
                "order": order,
            }),
        )
        .await?;
    }
    for order in 53..=54 {
        make(
            pool,
            "StatusPageResource",
            PROJECT_A,
            json!({
                "statusPageId": page,
                "displayName": format!("Old {order}"),
                "monitorId": gone,
                "order": order,
            }),
        )
        .await?;
    }

    let props = person(vec![UserPermission::allow("ProjectOwner")]);
    let told = server
        .told(
            &props,
            "query_status_pages",
            json!({ "statusPageId": page }),
        )
        .await?;
    assert_eq!(fields(&told, "resourceCount"), ["52"], "{told}");
    assert!(
        told.contains("first 50 of the 52 resources on this page."),
        "{told}"
    );
    Ok(())
}
