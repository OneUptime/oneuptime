//! What goes on around a problem as OneUptime AI reads it on the server itself
//! ([`SharedToolReads`](ou_mcp::SharedToolReads)): the security events, the pages that were sent,
//! and what one host and one application report.

use chrono::{Duration, Utc};
use ou_db_ch::testing::fresh_clickhouse;
use ou_db_pg::{InteractionProps, ReadAudience, UserPermission};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::harness::{
    insert, insert_row, iso, metric_point, record, TestResult, PAYMENTS, PROJECT_A, PROJECT_B,
};
use crate::resources::{host_point, make};
use crate::responses::{id, open};
use crate::security::event;
use crate::shared_reads::{a_run_about, member, person, Server};
use crate::shared_telemetry::{fields, window_of};

/// The one that matters is seldom among the newest: every event of the time that was asked is
/// counted, of those its reader may see.
#[tokio::test]
async fn every_security_event_is_counted() -> TestResult {
    let mut server = ou_testkit::or_skip!(Server::new().await?);
    let (_ch, client) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let now = Utc::now();
    let of = |project: &str, minutes: i64, more: Value| {
        event(project, now - Duration::minutes(minutes), more)
    };
    let mut events: Vec<Value> = (0..600).map(|_| of(PROJECT_A, 5, json!({}))).collect();
    events.push(of(
        PROJECT_A,
        300,
        json!({
            "className": "Process Activity", "severityName": "Critical", "observables": ["till-1"],
        }),
    ));
    // Of another service, whose sender named neither.
    let unnamed = json!({ "primaryEntityId": PAYMENTS, "className": "", "severityName": "" });
    events.extend((0..3).map(|_| of(PROJECT_A, 10, unnamed.clone())));
    events.push(of(PROJECT_B, 5, json!({})));
    events.push(of(PROJECT_A, 3 * 24 * 60, json!({})));
    insert(&client, "SecurityEventItemV1", &events).await?;
    server.clickhouse = Some(client);

    let project = ReadAudience::of_project(Uuid::parse_str(PROJECT_A)?);
    let for_all_readers = ReadAudience {
        telemetry_blocked_ids: vec![PAYMENTS.to_owned()],
        ..project.clone()
    };
    let owner = person(vec![UserPermission::allow("ProjectOwner")]);
    for (who, props, sees_payments) in [
        ("an owner", owner.clone(), true),
        ("OneUptime", InteractionProps::root(), true),
        ("a run", project.read_props(), true),
        ("a run for all readers", for_all_readers.read_props(), false),
    ] {
        let told = server
            .told(&props, "security_event_summary", json!({}))
            .await?;
        let (total, unnamed) = match sees_payments {
            true => (604, Some("- class=Base Event | severity=Unknown | count=3")),
            false => (601, None),
        };
        assert!(told.starts_with("Security event summary "), "{who}: {told}");
        let events = format!("({total} events)");
        let mut wanted = vec![
            events.as_str(),
            "- class=Authentication | severity=High | count=600",
        ];
        wanted.extend(unnamed);
        wanted.push("- class=Process Activity | severity=Critical | count=1");
        assert_eq!(told.lines().skip(1).collect::<Vec<_>>(), wanted, "{who}");
    }
    let told = server
        .told(
            &owner,
            "security_event_summary",
            json!({ "observable": "till-1" }),
        )
        .await?;
    assert!(told.contains("\n(1 event)\n"), "{told}");
    assert_eq!(fields(&told, "class"), ["Process Activity"], "{told}");
    Ok(())
}

/// A page about a private incident or alert is told to those who may open that, before the pages
/// are counted and cut to the ones asked for.
#[tokio::test]
async fn a_page_is_told_to_whoever_may_open_what_it_was_about() -> TestResult {
    let server = ou_testkit::or_skip!(Server::new().await?);
    open(
        &server.pool,
        "Alert",
        PROJECT_A,
        "Payroll host is down",
        9,
        "Identified",
        Duration::hours(3),
        json!({ "isPrivate": true }),
    )
    .await?;
    let now = Utc::now();
    let long_ago = now - Duration::days(9);
    for (project, at, about) in [
        (
            PROJECT_A,
            now - Duration::minutes(10),
            json!({ "triggeredByIncidentId": id("Customer data was copied") }),
        ),
        (
            PROJECT_A,
            now - Duration::minutes(20),
            json!({ "triggeredByAlertId": id("Payroll host is down") }),
        ),
        (
            PROJECT_A,
            now - Duration::minutes(30),
            json!({
                "triggeredByIncidentId": id("Checkout is down"), "aiHoldOutcome": "Handed off",
            }),
        ),
        (
            PROJECT_A,
            now - Duration::minutes(40),
            json!({ "triggeredByAlertId": id("Disk is 90% full") }),
        ),
        (
            PROJECT_A,
            long_ago,
            json!({ "triggeredByIncidentId": id("Search returns nothing") }),
        ),
        (
            PROJECT_B,
            now - Duration::minutes(5),
            json!({ "triggeredByAlertId": id("Another project's alert") }),
        ),
    ] {
        let mut page = json!({
            "status": "Execution Completed", "statusMessage": "Everybody was told",
            "userNotificationEventType": "Incident Created", "createdAt": iso(at),
        });
        if let (Some(page), Some(about)) = (page.as_object_mut(), about.as_object()) {
            page.extend(about.clone());
        }
        insert_row(
            &server.pool,
            "OnCallDutyPolicyExecutionLog",
            record(project, page),
        )
        .await?;
    }

    const OPEN: [&str; 2] = ["Incident #41: Checkout is down", "Alert: Disk is 90% full"];
    let private_incident = "Incident #44: Customer data was copied";
    let private_alert = "Alert: Payroll host is down";
    for (who, props, private) in [
        ("a member", member(), None),
        ("a run of the project", a_run_about(&[])?, None),
        (
            "a run about the incident",
            a_run_about(&[("Incident", "Customer data was copied")])?,
            Some(private_incident),
        ),
        (
            "a run about the alert",
            a_run_about(&[("Alert", "Payroll host is down")])?,
            Some(private_alert),
        ),
    ] {
        let mut wanted: Vec<&str> = private.into_iter().collect();
        wanted.extend(OPEN);
        let told = server
            .told(&props, "query_on_call_pages", json!({}))
            .await?;
        let label = format!("On-call pages, last 24h ({} found)\n", wanted.len());
        assert!(told.starts_with(&label), "{who}: {told}");
        assert_eq!(fields(&told, "trigger"), wanted, "{who}: {told}");
        // That OneUptime AI looked into it first, and how that ended.
        assert_eq!(fields(&told, "aiHoldOutcome"), ["Handed off"], "{told}");

        let told = server
            .told(&props, "query_on_call_pages", json!({ "limit": 1 }))
            .await?;
        assert!(
            told.starts_with(&format!(
                "On-call pages, last 24h (1 of {})\n",
                wanted.len()
            )),
            "{who}: {told}"
        );
        assert_eq!(fields(&told, "trigger"), wanted[..1], "{who}: {told}");

        // The pages of another time are told with that time, and not as the last ones.
        let (start, end) = (long_ago - Duration::hours(1), long_ago + Duration::hours(1));
        let told = server
            .told(
                &props,
                "query_on_call_pages",
                json!({ "startTime": iso(start), "endTime": iso(end) }),
            )
            .await?;
        assert_eq!(
            window_of(&told)?.1.timestamp_millis(),
            end.timestamp_millis()
        );
        assert_eq!(
            fields(&told, "trigger"),
            ["Incident #43: Search returns nothing"],
            "{who}: {told}"
        );
    }
    Ok(())
}

/// A host and an application are read by their ids, each project's its own, though another
/// project has a host of the same name.
#[tokio::test]
async fn a_host_and_an_application_are_read_by_their_ids() -> TestResult {
    let mut server = ou_testkit::or_skip!(Server::new().await?);
    let (_ch, client) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let now = Utc::now();
    let host = json!({ "name": "builder", "hostIdentifier": "builder" });
    let ours = make(&server.pool, "DockerHost", PROJECT_A, host.clone()).await?;
    let theirs = make(&server.pool, "DockerHost", PROJECT_B, host).await?;
    let application =
        |name: &str| json!({ "name": name, "clientType": "browser", "appIdentifier": name });
    let shop = make(
        &server.pool,
        "RumApplication",
        PROJECT_A,
        application("shop"),
    )
    .await?;
    let their_shop = make(
        &server.pool,
        "RumApplication",
        PROJECT_B,
        application("theirs"),
    )
    .await?;
    let container = |project: &str, name: &str, minutes: i64, cpu: f64| {
        let mut point = host_point(
            "builder",
            "container.cpu.utilization",
            now - Duration::minutes(minutes),
            cpu,
            json!({ "resource.container.runtime": "docker", "resource.container.name": name }),
        );
        point["projectId"] = json!(project);
        point
    };
    let paint = |project: &str, application: &str, value: f64| {
        let at = now - Duration::hours(2);
        let mut point = metric_point(project, application, "web_vital.lcp", at, value, json!({}));
        point["primaryEntityType"] = json!("RealUserMonitor");
        point
    };
    let mut points = vec![
        paint(PROJECT_A, &shop, 3000.0),
        paint(PROJECT_B, &their_shop, 9000.0),
    ];
    for minutes in 1..=30 {
        points.push(container(PROJECT_A, "api", minutes, 80.0));
        points.push(container(PROJECT_B, "theirs", minutes, 99.0));
    }
    insert(&client, "MetricItemV3", &points).await?;
    server.clickhouse = Some(client);

    let run = ReadAudience::of_project(Uuid::parse_str(PROJECT_A)?).read_props();
    for (who, props) in [
        ("a member", member()),
        ("OneUptime", InteractionProps::root()),
        ("a run", run),
    ] {
        let on = |host: &str, more: Value| {
            let mut arguments = json!({ "resourceType": "DockerHost", "resourceId": host });
            if let (Some(arguments), Some(more)) = (arguments.as_object_mut(), more.as_object()) {
                arguments.extend(more.clone());
            }
            arguments
        };
        let told = server
            .told(&props, "query_containers", on(&ours, json!({})))
            .await?;
        assert!(
            told.starts_with("Containers of Docker host builder, "),
            "{who}: {told}"
        );
        assert_eq!(fields(&told, "container"), ["api"], "{who}: {told}");

        let metric = json!({
            "signal": "metrics", "metricName": "container.cpu.utilization", "mode": "summary",
        });
        let told = server
            .told(
                &props,
                "query_resource_telemetry",
                on(&ours, metric.clone()),
            )
            .await?;
        let (start, end) = window_of(&told)?;
        assert_eq!(end - start, Duration::hours(1), "{who}: {told}");
        assert_eq!(fields(&told, "value"), ["80"], "{who}: {told}");
        assert_eq!(fields(&told, "observationCount"), ["30"], "{who}: {told}");

        let told = server
            .told(
                &props,
                "query_rum_web_vitals",
                json!({ "rumApplicationId": shop }),
            )
            .await?;
        assert_eq!(fields(&told, "average"), ["3000"], "{who}: {told}");
        assert_eq!(fields(&told, "rating"), ["Needs improvement"]);

        for (tool, arguments, why) in [
            (
                "query_containers",
                on(&theirs, json!({})),
                "Resource not found or you do not have access to it.",
            ),
            (
                "query_resource_telemetry",
                on(&theirs, metric),
                "Resource not found or you do not have access to it.",
            ),
            (
                "query_rum_web_vitals",
                json!({ "rumApplicationId": their_shop }),
                "The RUM application was not found or is not accessible.",
            ),
        ] {
            let refused = server.answer(&props, tool, arguments).await?;
            assert_eq!(refused.err().as_deref(), Some(why), "{who}: {tool}");
        }
    }
    Ok(())
}
