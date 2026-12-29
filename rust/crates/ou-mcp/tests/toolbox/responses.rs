//! The tools that read incidents and alerts: which there are, what one is about, what was done
//! about it, and the past ones that say the same - as far as the caller may open them.

use chrono::{Duration, Utc};
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use crate::harness::{
    insert_row, iso, lines, mcp, seed, Mcp, TestResult, DASHBOARD, MEMBER_TOKEN, PROJECT_A,
    PROJECT_B, USER,
};

/// Ids by what they are of, so a test names what it means.
pub(crate) fn id(name: &str) -> String {
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&Sha256::digest(name.as_bytes())[..16]);
    uuid::Builder::from_random_bytes(bytes)
        .into_uuid()
        .to_string()
}

/// What every row has beside what a test says of it.
pub(crate) fn with(project: &str, name: &str, more: Value) -> Value {
    let mut row = json!({ "_id": id(name), "version": 1, "projectId": project });
    if let (Some(row), Some(more)) = (row.as_object_mut(), more.as_object()) {
        row.extend(more.clone());
    }
    row
}

/// The projects' states and severities, their people, and a monitor of project A's. Project A
/// has a state of its own after Resolved, which is resolved too.
async fn seed_responses(pool: &PgPool) -> TestResult {
    for (project, states) in [
        (
            PROJECT_A,
            &["Identified", "Acknowledged", "Resolved", "Reviewed"][..],
        ),
        (PROJECT_B, &["Identified", "Acknowledged", "Resolved"]),
    ] {
        for table in ["Incident", "Alert"] {
            for (order, state) in (1..).zip(states) {
                let name = format!("{project}-{table}-{state}");
                insert_row(
                    pool,
                    &format!("{table}State"),
                    with(
                        project,
                        &name,
                        json!({
                            "name": state, "color": "#000000", "order": order,
                            "isCreatedState": order == 1,
                            "isAcknowledgedState": order == 2,
                            "isResolvedState": order == 3,
                        }),
                    ),
                )
                .await?;
            }
            let name = format!("{project}-{table}-Critical");
            insert_row(
                pool,
                &format!("{table}Severity"),
                with(
                    project,
                    &name,
                    json!({
                        "name": "Critical", "color": "#000000", "order": 1
                    }),
                ),
            )
            .await?;
        }
    }
    insert_row(
        pool,
        "User",
        json!({ "_id": USER, "version": 1, "name": "Ana Silva", "email": "ana@example.com" }),
    )
    .await?;
    insert_row(
        pool,
        "Team",
        with(PROJECT_A, "payments team", json!({ "name": "Payments" })),
    )
    .await?;
    insert_row(
        pool,
        "MonitorStatus",
        with(
            PROJECT_A,
            "operational",
            json!({
                "name": "Operational", "color": "#000000", "priority": 1
            }),
        ),
    )
    .await?;
    insert_row(
        pool,
        "Monitor",
        with(
            PROJECT_A,
            "checkout monitor",
            json!({
                "name": "Checkout page", "monitorType": "Website",
                "currentMonitorStatusId": id("operational"),
            }),
        ),
    )
    .await?;
    Ok(())
}

/// An incident or an alert of `project`, opened `ago`, in `state`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn open(
    pool: &PgPool,
    table: &str,
    project: &str,
    title: &str,
    number: i32,
    state: &str,
    ago: Duration,
    more: Value,
) -> TestResult {
    let mut row = with(
        project,
        title,
        json!({
            "title": title,
            "createdAt": iso(Utc::now() - ago),
        }),
    );
    let lower = table.to_lowercase();
    row[format!("{lower}Number")] = json!(number);
    row[format!("current{table}StateId")] = json!(id(&format!("{project}-{table}-{state}")));
    row[format!("{lower}SeverityId")] = json!(id(&format!("{project}-{table}-Critical")));
    if let (Some(row), Some(more)) = (row.as_object_mut(), more.as_object()) {
        row.extend(more.clone());
    }
    insert_row(pool, table, row).await
}

/// Project A's incidents and alerts, a private incident among them, and project B's own.
pub(crate) async fn seeded(
    pool: &PgPool,
    client: ou_db_ch::ClickHouseClient,
) -> Result<Mcp, Box<dyn std::error::Error>> {
    seed_records(pool).await?;
    mcp(pool, client, "")
}

/// The records of [`seeded`].
pub(crate) async fn seed_records(pool: &PgPool) -> TestResult {
    seed(pool).await?;
    seed_responses(pool).await?;
    open(
        pool,
        "Incident",
        PROJECT_A,
        "Checkout is down",
        41,
        "Acknowledged",
        Duration::days(40),
        json!({
            "description": "Customers such as joe@example.com cannot pay",
            "rootCause": "The connection pool was exhausted after the 14:02 release",
            "remediationNotes": "Raised the pool size and rolled back",
        }),
    )
    .await?;
    open(
        pool,
        "Incident",
        PROJECT_A,
        "Login is slow",
        42,
        "Reviewed",
        Duration::hours(30),
        json!({}),
    )
    .await?;
    open(
        pool,
        "Incident",
        PROJECT_A,
        "Search returns nothing",
        43,
        "Identified",
        Duration::hours(2),
        json!({}),
    )
    .await?;
    open(
        pool,
        "Incident",
        PROJECT_A,
        "Customer data was copied",
        44,
        "Identified",
        Duration::hours(1),
        json!({ "isPrivate": true, "rootCause": "The connection pool was exhausted" }),
    )
    .await?;
    open(
        pool,
        "Incident",
        PROJECT_B,
        "Another project's checkout is down",
        1,
        "Identified",
        Duration::hours(1),
        json!({ "rootCause": "The connection pool was exhausted" }),
    )
    .await?;
    open(
        pool,
        "Alert",
        PROJECT_A,
        "Disk is 90% full",
        7,
        "Identified",
        Duration::days(3),
        json!({ "monitorId": id("checkout monitor"), "description": "No space left on db-1" }),
    )
    .await?;
    open(
        pool,
        "Alert",
        PROJECT_A,
        "Queue is growing",
        8,
        "Resolved",
        Duration::hours(2),
        json!({}),
    )
    .await?;
    open(
        pool,
        "Alert",
        PROJECT_B,
        "Another project's alert",
        1,
        "Identified",
        Duration::hours(2),
        json!({}),
    )
    .await
}

#[tokio::test]
async fn incidents_are_listed_by_state_and_one_is_read_in_full() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let mcp = seeded(&pool, client).await?;
    let checkout = id("Checkout is down");
    for (table, columns, values) in [
        (
            "IncidentMonitor",
            r#""incidentId", "monitorId""#,
            (&checkout, id("checkout monitor")),
        ),
        (
            "IncidentLabel",
            r#""incidentId", "labelId""#,
            (&checkout, crate::harness::STOREFRONT_LABEL.to_owned()),
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO \"{table}\" ({columns}) VALUES ($1, $2)"
        )))
        .bind(Uuid::parse_str(values.0)?)
        .bind(Uuid::parse_str(&values.1)?)
        .execute(&pool)
        .await?;
    }
    insert_row(
        &pool,
        "IncidentOwnerTeam",
        with(
            PROJECT_A,
            "owner team",
            json!({ "incidentId": checkout, "teamId": id("payments team") }),
        ),
    )
    .await?;
    insert_row(
        &pool,
        "IncidentOwnerUser",
        with(
            PROJECT_A,
            "owner user",
            json!({ "incidentId": checkout, "userId": USER }),
        ),
    )
    .await?;
    let key = &mcp.keys.member_a;
    let titles = |answer: &Value| -> Vec<String> {
        lines(answer)
            .iter()
            .filter_map(|line| {
                let title = line
                    .split(" | ")
                    .find_map(|field| field.strip_prefix("title="))?;
                Some(title.to_owned())
            })
            .collect()
    };

    // What is open now, whenever it was opened; what was resolved, a state after Resolved too. A
    // private incident is not listed, nor counted, for a member it is not shared with.
    let active = mcp
        .read(key, "query_incidents", json!({ "state": "active" }))
        .await?;
    assert_eq!(
        titles(&active),
        ["Search returns nothing", "Checkout is down"],
        "{active}"
    );
    assert_eq!(
        active["citation"]["label"],
        json!("Active incidents (2 total)")
    );
    assert_eq!(
        active["citation"]["url"],
        json!(format!("{DASHBOARD}/{PROJECT_A}/incidents?filters=none"))
    );
    let resolved = mcp
        .read(key, "query_incidents", json!({ "state": "resolved" }))
        .await?;
    assert_eq!(titles(&resolved), ["Login is slow"], "{resolved}");
    assert_eq!(
        resolved["citation"]["label"],
        json!("Resolved incidents, last 168h (1 total)")
    );
    let recent = mcp
        .read(key, "query_incidents", json!({ "createdWithinHours": 24 }))
        .await?;
    assert_eq!(titles(&recent), ["Search returns nothing"], "{recent}");
    assert!(
        lines(&recent)[0].contains("incidentNumber=43 | title=Search returns nothing | state=Identified | severity=Critical | createdAt="),
        "{recent}"
    );
    // A page of them, then past the last one.
    let page = mcp
        .read(
            key,
            "query_incidents",
            json!({ "state": "active", "limit": 1, "skip": 1 }),
        )
        .await?;
    assert_eq!(titles(&page), ["Checkout is down"], "{page}");
    assert!(
        page["data"].as_str().is_some_and(|data| data
            .starts_with("Showing rows 2\u{2013}2 of 2 total. Pass skip to page further.\n")),
        "{page}"
    );
    let past = mcp
        .read(
            key,
            "query_incidents",
            json!({ "state": "active", "skip": 9 }),
        )
        .await?;
    assert_eq!(
        past["data"],
        json!("No rows at skip=9; there are 2 total. Lower skip to page back.\n(no rows found)")
    );
    assert_eq!(
        mcp.refusal(key, "query_incidents", json!({ "state": "open" }))
            .await?,
        (
            400,
            "Invalid state: open. Use one of: active, resolved, any.".to_owned()
        )
    );
    let theirs = mcp
        .read(&mcp.keys.member_b, "query_incidents", json!({}))
        .await?;
    assert_eq!(
        titles(&theirs),
        ["Another project's checkout is down"],
        "{theirs}"
    );

    // One in full: what it is about, whose it is, and why it happened, with the address redacted.
    let full = mcp
        .read(key, "query_incidents", json!({ "incidentId": checkout }))
        .await?;
    let row = &lines(&full)[0];
    for wanted in [
        "incidentNumber=41 | title=Checkout is down | description=Customers such as [redacted-email] cannot pay | state=Acknowledged",
        "ownerTeams=Payments | ownerUsers=Ana Silva | affectedMonitors=Checkout page | labels=storefront",
        "rootCause=The connection pool was exhausted after the 14:02 release | remediationNotes=Raised the pool size and rolled back",
        "telemetryWindowStart=",
    ] {
        assert!(row.contains(wanted), "{wanted}: {full}");
    }
    assert_eq!(
        full["citation"],
        json!({
            "label": "Incident #41",
            "url": format!("{DASHBOARD}/{PROJECT_A}/incidents/{checkout}"),
            "target": { "type": "IncidentView", "params": { "incidentId": checkout } },
        })
    );
    // One that is private, or another project's, is not there.
    for hidden in [
        "Customer data was copied",
        "Another project's checkout is down",
    ] {
        let answer = mcp
            .read(key, "query_incidents", json!({ "incidentId": id(hidden) }))
            .await?;
        assert_eq!(
            answer["data"],
            json!("(no rows found)"),
            "{hidden}: {answer}"
        );
        assert_eq!(
            answer["citation"]["label"],
            json!(format!("Incident {}", id(hidden)))
        );
    }
    let (status, why) = mcp
        .refusal(key, "query_incidents", json!({ "incidentId": "41" }))
        .await?;
    assert_eq!(status, 400);
    assert!(
        why.starts_with("incidentId \"41\" is not a valid ID"),
        "{why}"
    );
    let signed_in = mcp
        .call_signed_in(
            MEMBER_TOKEN,
            "query_incidents",
            json!({ "state": "active" }),
        )
        .await?
        .map_err(|failure| failure.message)?;
    assert_eq!(signed_in["rowCount"], json!(2), "{signed_in}");

    // Alerts, each with the monitor it is of.
    let alerts = mcp
        .read(key, "query_alerts", json!({ "state": "Active" }))
        .await?;
    assert_eq!(titles(&alerts), ["Disk is 90% full"], "{alerts}");
    assert!(
        lines(&alerts)[0].contains("severity=Critical | monitor=Checkout page | createdAt="),
        "{alerts}"
    );
    assert_eq!(
        alerts["citation"]["label"],
        json!("Active alerts (1 found)")
    );
    let alerts = mcp.read(key, "query_alerts", json!({})).await?;
    assert_eq!(titles(&alerts), ["Queue is growing"], "{alerts}");
    assert_eq!(
        alerts["citation"]["label"],
        json!("Alerts, last 24h (1 found)")
    );
    let alerts = mcp
        .read(
            key,
            "query_alerts",
            json!({ "createdWithinHours": 720, "limit": 1 }),
        )
        .await?;
    assert_eq!(
        alerts["citation"]["label"],
        json!("Alerts, last 720h (1 of 2)"),
        "{alerts}"
    );
    let alert = id("Disk is 90% full");
    let full = mcp
        .read(key, "query_alerts", json!({ "alertId": alert }))
        .await?;
    assert!(
        lines(&full)[0].contains("alertNumber=7 | title=Disk is 90% full | description=No space left on db-1 | state=Identified"),
        "{full}"
    );
    assert_eq!(
        full["citation"]["url"],
        json!(format!("{DASHBOARD}/{PROJECT_A}/alerts/{alert}"))
    );
    // A key that may read incidents alone reads no alert.
    let (status, why) = mcp
        .refusal(&mcp.keys.incidents_a, "query_alerts", json!({}))
        .await?;
    assert_eq!(
        (status, why.as_str()),
        (403, "Permission denied for tool: query_alerts")
    );
    Ok(())
}

#[tokio::test]
async fn a_timeline_is_what_was_done_and_by_whom_the_newest_last() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let mcp = seeded(&pool, client).await?;
    let incident = id("Checkout is down");
    let minutes_ago = |minutes: i64| iso(Utc::now() - Duration::minutes(minutes));
    let state = |name: &str| id(&format!("{PROJECT_A}-Incident-{name}"));
    let of = |name: &str, more: Value| {
        let mut row = with(PROJECT_A, name, more);
        row["incidentId"] = json!(incident);
        row
    };
    for (table, row) in [
        (
            "IncidentStateTimeline",
            of(
                "declared",
                json!({ "incidentStateId": state("Identified"), "createdAt": minutes_ago(60), "startsAt": minutes_ago(60) }),
            ),
        ),
        (
            "IncidentStateTimeline",
            of(
                "acknowledged",
                json!({ "incidentStateId": state("Acknowledged"), "createdAt": minutes_ago(50), "startsAt": minutes_ago(50), "createdByUserId": USER, "rootCause": "Paged from the app" }),
            ),
        ),
        (
            "IncidentInternalNote",
            of(
                "internal",
                json!({ "note": "Rolling back, ask joe@example.com", "createdAt": minutes_ago(40), "createdByUserId": USER }),
            ),
        ),
        (
            "IncidentPublicNote",
            of(
                "published",
                json!({ "note": "We are looking into it", "isPublished": true, "createdAt": minutes_ago(45), "postedAt": minutes_ago(30) }),
            ),
        ),
        (
            "IncidentPublicNote",
            of(
                "waiting",
                json!({ "note": "Not approved yet", "isPublished": false, "createdAt": minutes_ago(29) }),
            ),
        ),
        (
            "IncidentFeed",
            of(
                "feed",
                json!({ "feedInfoInMarkdown": "Paged the on-call policy", "incidentFeedEventType": "OnCallPolicy", "displayColor": "#000000", "createdAt": minutes_ago(20) }),
            ),
        ),
        (
            "IncidentFeed",
            of(
                "feed of a state",
                json!({ "feedInfoInMarkdown": "State changed", "incidentFeedEventType": "IncidentStateChanged", "displayColor": "#000000", "createdAt": minutes_ago(50) }),
            ),
        ),
    ] {
        insert_row(&pool, table, row).await?;
    }
    let key = &mcp.keys.member_a;

    let answer = mcp
        .read(
            key,
            "get_incident_timeline",
            json!({ "incidentId": incident }),
        )
        .await?;
    let entries: Vec<String> = lines(&answer)
        .into_iter()
        .map(|line| {
            line.split_once(" | ")
                .map_or(String::new(), |(_, rest)| rest.to_owned())
        })
        .collect();
    assert_eq!(
        entries,
        [
            "type=state-change | entry=State changed to Identified",
            "type=state-change | author=Ana Silva | entry=State changed to Acknowledged. Root cause: Paged from the app",
            "type=internal-note | author=Ana Silva | entry=Rolling back, ask [redacted-email]",
            "type=public-note | entry=We are looking into it",
            "type=feed | entry=Paged the on-call policy | eventType=OnCallPolicy",
        ],
        "{answer}"
    );
    assert_eq!(
        answer["citation"]["label"],
        json!("Incident #41 timeline (5 entries)")
    );
    assert_eq!(answer["citation"]["target"]["type"], json!("IncidentView"));
    // The newest of them when there are more than asked for.
    let newest = mcp
        .read(
            key,
            "get_incident_timeline",
            json!({ "incidentId": incident, "limit": 2 }),
        )
        .await?;
    let data = newest["data"].as_str().ok_or("data")?;
    assert!(
        data.starts_with("Showing the newest 2 of 5 timeline entries, oldest first. The earlier ones are left out.\n"),
        "{newest}"
    );
    assert!(
        data.contains("We are looking into it") && data.contains("Paged the on-call policy"),
        "{newest}"
    );

    for hidden in [
        "Customer data was copied",
        "Another project's checkout is down",
    ] {
        let answer = mcp
            .read(
                key,
                "get_incident_timeline",
                json!({ "incidentId": id(hidden) }),
            )
            .await?;
        assert_eq!(
            answer["data"],
            json!(format!(
                "Incident {} was not found in this project.",
                id(hidden)
            ))
        );
        assert_eq!(answer["rowCount"], json!(0));
    }
    let missing = mcp.read(key, "get_incident_timeline", json!({})).await?;
    assert_eq!(
        missing["citation"],
        json!({
            "label": "Incident timeline (no incident id)",
            "url": format!("{DASHBOARD}/{PROJECT_A}/incidents?filters=none"),
            "target": { "type": "Incidents" },
        })
    );

    // An alert's, the same way.
    let alert = id("Disk is 90% full");
    insert_row(&pool, "AlertStateTimeline", with(PROJECT_A, "alert acknowledged", json!({ "alertId": alert, "alertStateId": id(&format!("{PROJECT_A}-Alert-Acknowledged")), "createdAt": minutes_ago(10) }))).await?;
    insert_row(
        &pool,
        "AlertInternalNote",
        with(
            PROJECT_A,
            "alert note",
            json!({ "alertId": alert, "note": "Growing the volume", "createdAt": minutes_ago(5) }),
        ),
    )
    .await?;
    let answer = mcp
        .read(key, "get_alert_timeline", json!({ "alertId": alert }))
        .await?;
    assert_eq!(answer["rowCount"], json!(2), "{answer}");
    assert!(
        lines(&answer)[0].ends_with("type=state-change | entry=State changed to Acknowledged"),
        "{answer}"
    );
    assert!(
        lines(&answer)[1].ends_with("type=internal-note | entry=Growing the volume"),
        "{answer}"
    );
    assert_eq!(
        answer["citation"]["label"],
        json!("Alert #7 timeline (2 entries)")
    );
    Ok(())
}

#[tokio::test]
async fn past_records_are_found_by_what_happened_in_any_words() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let mcp = seeded(&pool, client).await?;
    let key = &mcp.keys.member_a;

    // "Too many connections" is an exhausted pool. The private incident and the other project's
    // say the same, and are neither shown nor counted.
    let found = mcp
        .read(
            key,
            "search_incidents",
            json!({ "searchText": "too many connections" }),
        )
        .await?;
    assert_eq!(found["rowCount"], json!(1), "{found}");
    let row = &lines(&found)[0];
    assert!(
        row.contains("incidentNumber=41 | title=Checkout is down"),
        "{found}"
    );
    assert!(
        row.contains("matchedOn=connection pool exhausted | similarity=0."),
        "{found}"
    );
    assert!(
        row.contains("rootCause=The connection pool was exhausted after the 14:02 release"),
        "{found}"
    );
    assert_eq!(
        found["citation"]["label"],
        json!("Incident search \"too many connections\" (1 found)")
    );
    let theirs = mcp
        .read(
            &mcp.keys.member_b,
            "search_incidents",
            json!({ "searchText": "too many connections" }),
        )
        .await?;
    assert!(
        lines(&theirs)[0].contains("Another project's checkout is down"),
        "{theirs}"
    );
    // As typed, too, whatever it means.
    let typed = mcp
        .read(key, "search_incidents", json!({ "searchText": "14:02" }))
        .await?;
    assert!(
        lines(&typed)[0].contains("matchedOn=the text \"14:02\""),
        "{typed}"
    );
    // A wildcard is a character.
    let wild = mcp
        .read(key, "search_incidents", json!({ "searchText": "%" }))
        .await?;
    assert_eq!(wild["rowCount"], json!(0), "{wild}");
    let none = mcp
        .read(
            key,
            "search_incidents",
            json!({ "searchText": "certificate expired", "createdWithinHours": 48 }),
        )
        .await?;
    assert_eq!(
        none["data"],
        json!("No past incident created in the last 48 hours matches \"certificate expired\", by meaning or as typed. Try other words for what happened, or a longer createdWithinHours.")
    );
    let unasked = mcp.read(key, "search_incidents", json!({})).await?;
    assert_eq!(
        unasked["data"],
        json!("Error: searchText is required. Provide the text to search past incidents for.")
    );

    let alerts = mcp
        .read(
            key,
            "search_alerts",
            json!({ "searchText": "out of disk space" }),
        )
        .await?;
    assert_eq!(alerts["rowCount"], json!(1), "{alerts}");
    assert!(
        lines(&alerts)[0].contains(
            "title=Disk is 90% full | state=Identified | severity=Critical | monitor=Checkout page"
        ),
        "{alerts}"
    );
    assert!(
        lines(&alerts)[0].contains("matchedOn=disk full"),
        "{alerts}"
    );
    Ok(())
}
