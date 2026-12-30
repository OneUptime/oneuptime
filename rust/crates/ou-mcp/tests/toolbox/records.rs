//! The tools that read what a project watches, promises and does about it: monitors, SLOs, on-call
//! and runbooks - as far as the caller may open them.

use chrono::{Duration, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::harness::{
    insert_row, iso, lines, mcp, record, seed, TestResult, DASHBOARD, MEMBER_TOKEN,
    ON_CALL_LOGS_ONLY_TOKEN, PROJECT_A, PROJECT_B, STOREFRONT_LABEL, USER,
};

type Made = Result<String, Box<dyn std::error::Error>>;

/// Makes a record of `project` in `table`: its ID.
async fn make(pool: &PgPool, table: &str, project: &str, fields: Value) -> Made {
    let row = record(project, fields);
    let id = row["_id"].as_str().unwrap_or_default().to_owned();
    insert_row(pool, table, row).await?;
    Ok(id)
}

/// Puts the label `storefront` on a record, by the join table of its kind.
async fn label(pool: &PgPool, join_table: &str, key: &str, id: &str) -> TestResult {
    let sql = format!(
        "INSERT INTO \"{join_table}\" (\"{key}\", \"labelId\") VALUES ('{id}', '{STOREFRONT_LABEL}')"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql)).execute(pool).await?;
    Ok(())
}

/// Ana Silva, whom the tests' monitors and pages are for.
async fn ana(pool: &PgPool) -> TestResult {
    insert_row(
        pool,
        "User",
        json!({ "_id": USER, "version": 1, "name": "Ana Silva", "email": "ana@example.com" }),
    )
    .await
}

/// What the rows of an answer say of `field`, in order.
fn field<'a>(rows: &'a [String], field: &str) -> Vec<&'a str> {
    rows.iter()
        .filter_map(|row| {
            row.split(" | ")
                .find_map(|part| part.strip_prefix(field)?.strip_prefix('='))
        })
        .collect()
}

#[tokio::test]
async fn monitors_are_read_with_what_their_status_is_worth() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    ana(&pool).await?;
    let now = Utc::now();
    let status = |name: &str, priority: i64| {
        json!({
            "name": name, "color": "#123456", "priority": priority,
            "isOperationalState": priority == 1, "isOfflineState": priority == 3,
        })
    };
    let up = make(&pool, "MonitorStatus", PROJECT_A, status("Operational", 1)).await?;
    make(&pool, "MonitorStatus", PROJECT_A, status("Degraded", 2)).await?;
    let down = make(&pool, "MonitorStatus", PROJECT_A, status("Offline", 3)).await?;
    let their_down = make(&pool, "MonitorStatus", PROJECT_B, status("Offline", 3)).await?;
    let monitor = |name: &str, status: &str, more: Value| {
        let mut fields = json!({
            "name": name, "monitorType": "Website", "currentMonitorStatusId": status,
            "monitoringInterval": "* * * * *", "firstMeasuredAt": iso(now),
        });
        if let (Some(fields), Some(more)) = (fields.as_object_mut(), more.as_object()) {
            fields.extend(more.clone());
        }
        fields
    };
    let checkout = make(
        &pool,
        "Monitor",
        PROJECT_A,
        monitor("Checkout page", &down, json!({})),
    )
    .await?;
    label(&pool, "MonitorLabel", "monitorId", &checkout).await?;
    make(
        &pool,
        "Monitor",
        PROJECT_A,
        monitor("Search API", &up, json!({})),
    )
    .await?;
    make(
        &pool,
        "Monitor",
        PROJECT_A,
        monitor(
            "New page",
            &up,
            json!({ "firstMeasuredAt": null, "createdAt": iso(now) }),
        ),
    )
    .await?;
    let off = make(
        &pool,
        "Monitor",
        PROJECT_A,
        monitor("Old job", &down, json!({ "disableActiveMonitoring": true })),
    )
    .await?;
    make(
        &pool,
        "Monitor",
        PROJECT_A,
        monitor("Gone", &down, json!({ "isArchived": true })),
    )
    .await?;
    make(
        &pool,
        "Monitor",
        PROJECT_B,
        monitor("Theirs", &their_down, json!({})),
    )
    .await?;
    make(
        &pool,
        "MonitorOwnerUser",
        PROJECT_A,
        json!({ "monitorId": checkout, "userId": USER }),
    )
    .await?;
    for (status, minutes) in [(&up, 60), (&down, 5)] {
        make(
            &pool,
            "MonitorStatusTimeline",
            PROJECT_A,
            json!({
                "monitorId": checkout, "monitorStatusId": status,
                "createdAt": iso(now - Duration::minutes(minutes)),
            }),
        )
        .await?;
    }
    let mcp = mcp(&pool, client, "")?;
    let member = &mcp.keys.member_a;

    // What is broken first, then the rest by name, and last the one nobody checks.
    let all = mcp.read(member, "query_monitors", json!({})).await?;
    let rows = lines(&all);
    assert_eq!(
        field(&rows, "name"),
        ["Checkout page", "New page", "Search API", "Old job"],
        "{all}"
    );
    assert_eq!(field(&rows, "notCheckedYet"), ["Waiting for data"]);
    assert_eq!(field(&rows, "monitoringOff"), ["true"]);
    assert!(rows[0].starts_with("Rows with monitoringOff=true"), "{all}");
    assert!(rows[1].starts_with("Rows with notCheckedYet"), "{all}");
    assert_eq!(all["citation"]["label"], json!("Monitors (4 found)"));
    let paged = mcp
        .read(member, "query_monitors", json!({ "limit": 1, "skip": 1 }))
        .await?;
    assert!(
        lines(&paged)[0].starts_with("Showing rows 2\u{2013}2 of 4 total."),
        "{paged}"
    );

    for (arguments, names, label) in [
        (
            json!({ "problemsOnly": true }),
            &["Checkout page"][..],
            "Monitors with problems (1 found)",
        ),
        (
            json!({ "monitorStatusName": "OFFLINE" }),
            &["Checkout page"],
            "Monitors in status \"OFFLINE\" (1 found)",
        ),
        (
            json!({ "monitorStatusName": "degr" }),
            &[],
            "Monitors in status \"degr\" (0 found)",
        ),
        (
            json!({ "nameSearch": "PAGE" }),
            &["Checkout page", "New page"],
            "Monitors (2 found)",
        ),
    ] {
        let found = mcp
            .read(member, "query_monitors", arguments.clone())
            .await?;
        assert_eq!(field(&lines(&found), "name"), names, "{arguments}: {found}");
        assert_eq!(found["citation"]["label"], json!(label));
    }
    let unknown = mcp
        .read(
            member,
            "query_monitors",
            json!({ "monitorStatusName": "Broken" }),
        )
        .await?;
    assert_eq!(
        unknown["data"],
        json!("No monitor status matches \"Broken\". Statuses in this project: Operational, Degraded, Offline. Retry with one of these names, or use problemsOnly=true for all non-operational monitors.")
    );

    // One, with its owners and its status changes, the newest first.
    let one = mcp
        .read(member, "query_monitors", json!({ "monitorId": checkout }))
        .await?;
    let rows = lines(&one);
    assert_eq!(rows.len(), 3, "{one}");
    assert_eq!(field(&rows, "ownerUsers"), ["Ana Silva"]);
    assert_eq!(field(&rows, "status"), ["Offline", "Operational"]);
    assert_eq!(
        one["citation"],
        json!({
            "label": "Monitor Checkout page + status timeline",
            "url": format!("{DASHBOARD}/{PROJECT_A}/monitors/{checkout}"),
            "target": { "type": "MonitorView", "params": { "monitorId": checkout } },
        })
    );
    let one = mcp
        .read(member, "query_monitors", json!({ "monitorId": off }))
        .await?;
    assert!(
        lines(&one)[0].starts_with("This monitor's monitoring is turned off"),
        "{one}"
    );

    // A member for one label reads its monitors, and finds no other by its ID.
    let labelled = &mcp.keys.storefront_member_a;
    let theirs = mcp.read(labelled, "query_monitors", json!({})).await?;
    assert_eq!(
        field(&lines(&theirs), "name"),
        ["Checkout page"],
        "{theirs}"
    );
    let hidden = mcp
        .read(labelled, "query_monitors", json!({ "monitorId": off }))
        .await?;
    assert_eq!(hidden["rowCount"], json!(0), "{hidden}");
    assert_eq!(
        mcp.refusal(&mcp.keys.storefront_a, "query_monitors", json!({}))
            .await?,
        (403, "Permission denied for tool: query_monitors".to_owned())
    );
    Ok(())
}

#[tokio::test]
async fn slos_are_read_with_their_rules_and_their_policy() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    let slo = make(
        &pool,
        "ServiceLevelObjective",
        PROJECT_A,
        json!({
            "name": "Checkout answers", "sliType": "Request Success", "targetPercentage": 99.9,
            "windowType": "Rolling", "windowDays": 30, "sloStatus": "At Risk",
            "currentSliPercentage": 99.88, "errorBudgetRemainingEvents": 120,
            "errorBudgetTotalEvents": 1000, "goodEventCount": 998800, "totalEventCount": 1000000,
            "currentErrorBudgetPolicyTierName": "Freeze", "deploymentsAllowed": false,
            "deploymentsFrozenAt": "2026-05-14T10:00:00Z",
        }),
    )
    .await?;
    sqlx::query(r#"INSERT INTO "ServiceLevelObjectiveService" ("serviceLevelObjectiveId", "serviceId") VALUES ($1::uuid, $2::uuid)"#)
        .bind(&slo)
        .bind(crate::harness::CHECKOUT)
        .execute(&pool)
        .await?;
    make(
        &pool,
        "ServiceLevelObjective",
        PROJECT_A,
        json!({
            "name": "Retired", "sliType": "Monitor Uptime", "targetPercentage": 99,
            "isArchived": true, "sloStatus": "Healthy", "windowType": "Calendar Month",
            // Nine to five.
            "serviceHours": {
                "_type": "RestrictionTimes",
                "value": {
                    "restrictionType": "Daily",
                    "dayRestrictionTimes": {
                        "startTime": { "_type": "DateTime", "value": "2026-01-05T14:00:00.000Z" },
                        "endTime": { "_type": "DateTime", "value": "2026-01-05T22:00:00.000Z" },
                    },
                    "weeklyRestrictionTimes": [],
                },
            },
            "serviceHoursTimezone": "America/Detroit",
        }),
    )
    .await?;
    make(
        &pool,
        "ServiceLevelObjectiveBurnRateRule",
        PROJECT_A,
        json!({
            "serviceLevelObjectiveId": slo, "name": "Fast burn", "burnRateThreshold": 14.4,
            "longWindowInMinutes": 60, "shortWindowInMinutes": 5, "shouldCreateIncident": true,
        }),
    )
    .await?;
    make(
        &pool,
        "ServiceLevelObjectiveMonitorRule",
        PROJECT_A,
        json!({
            "serviceLevelObjectiveId": slo, "name": "Storefront",
            "criteria": {
                "schemaVersion": 1, "filterCondition": "All",
                "filters": [{ "field": "monitorLabels", "operator": "HasAnyOf", "value": [STOREFRONT_LABEL] }],
            },
        }),
    )
    .await?;
    for (name, threshold, freezes) in [("Freeze", 10, true), ("Watch", 50, false)] {
        make(
            &pool,
            "ServiceLevelObjectiveErrorBudgetPolicyTier",
            PROJECT_A,
            json!({
                "serviceLevelObjectiveId": slo, "name": name, "thresholdPercentage": threshold,
                "whatWeDo": format!("{name} the releases"), "freezesDeployments": freezes,
            }),
        )
        .await?;
    }
    let mcp = mcp(&pool, client, "")?;
    let member = &mcp.keys.member_a;

    let listed = mcp.read(member, "query_slos", json!({})).await?;
    let rows = lines(&listed);
    assert_eq!(field(&rows, "name"), ["Checkout answers"], "{listed}");
    assert_eq!(field(&rows, "window"), ["Rolling 30d"]);
    assert_eq!(field(&rows, "deploymentsAllowed"), ["false"]);
    assert_eq!(listed["citation"]["label"], json!("SLOs (1 found)"));
    let every = mcp
        .read(member, "query_slos", json!({ "includeArchived": true }))
        .await?;
    assert_eq!(
        field(&lines(&every), "name"),
        ["Checkout answers", "Retired"]
    );
    // What its numbers are measured over, which a reader cannot see from them.
    assert_eq!(
        field(&lines(&every), "window"),
        [
            "Rolling 30d",
            "Calendar Month during service hours (America/Detroit)"
        ]
    );
    let at_risk = mcp
        .read(member, "query_slos", json!({ "sloStatus": "at risk" }))
        .await?;
    assert_eq!(
        at_risk["citation"]["label"],
        json!("At Risk SLOs (1 found)")
    );
    let unknown = mcp
        .read(member, "query_slos", json!({ "sloStatus": "Fine" }))
        .await?;
    assert_eq!(
        unknown["data"],
        json!("Error: sloStatus \"Fine\" is not a valid SLO status. Valid values: Healthy, At Risk, Budget Exhausted, Waiting, Misconfigured, Paused.")
    );

    let one = mcp
        .read(member, "query_slos", json!({ "sloId": slo }))
        .await?;
    let said = one["data"].as_str().unwrap_or_default();
    for words in [
        "errorBudgetRemaining=120 of 1,000 failed requests left",
        "services=checkout",
        "deploymentsFrozenAt=2026-05-14T10:00:00.000Z",
        "matches=Labels has any of \"storefront\"",
        "record=burnRateRule",
        "createsAlert=true",
        "createsIncident=true",
        "appliesWhen=error budget left at or below 10%",
        "whatWeDo=Freeze the releases",
        "does not have these burn-rate rules OneUptime recommends",
        "Slow burn (burn rate 6x over 360 minutes",
    ] {
        assert!(said.contains(words), "no {words:?} in {said}");
    }
    // The tiers as the budget reaches them.
    assert!(
        said.find("Watch the releases") < said.find("Freeze the releases"),
        "{said}"
    );
    assert_eq!(
        one["citation"]["url"],
        json!(format!("{DASHBOARD}/{PROJECT_A}/slos/{slo}"))
    );
    // Another project's caller finds nothing by its ID, and none of its rules.
    let theirs = mcp
        .read(&mcp.keys.member_b, "query_slos", json!({ "sloId": slo }))
        .await?;
    assert_eq!(theirs["data"], json!("(no rows found)"));
    Ok(())
}

#[tokio::test]
async fn on_call_says_who_is_paged_and_who_was() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    ana(&pool).await?;
    let now = Utc::now();
    let team = make(&pool, "Team", PROJECT_A, json!({ "name": "Payments" })).await?;
    let bo = "c9999999-9999-4999-8999-999999999999";
    insert_row(
        &pool,
        "User",
        json!({ "_id": bo, "version": 1, "name": "Bo Berg", "email": "bo@example.com" }),
    )
    .await?;
    let weekly = make(
        &pool,
        "OnCallDutyPolicySchedule",
        PROJECT_A,
        json!({
            "name": "Weekly", "currentUserIdOnRoster": USER, "nextUserIdOnRoster": bo,
            "rosterStartAt": "2026-05-11T09:00:00Z",
        }),
    )
    .await?;
    make(
        &pool,
        "OnCallDutyPolicySchedule",
        PROJECT_A,
        json!({ "name": "Nights" }),
    )
    .await?;
    let policy = make(
        &pool,
        "OnCallDutyPolicy",
        PROJECT_A,
        json!({ "name": "Primary" }),
    )
    .await?;
    label(
        &pool,
        "OnCallDutyPolicyLabel",
        "onCallDutyPolicyId",
        &policy,
    )
    .await?;
    let archived = make(
        &pool,
        "OnCallDutyPolicy",
        PROJECT_A,
        json!({ "name": "Old", "isArchived": true }),
    )
    .await?;
    make(
        &pool,
        "OnCallDutyPolicy",
        PROJECT_A,
        json!({ "name": "Second" }),
    )
    .await?;
    let mut rules = Vec::new();
    for (order, name) in [(1, "First"), (2, "Then"), (3, "Last")] {
        rules.push(
            make(
                &pool,
                "OnCallDutyPolicyEscalationRule",
                PROJECT_A,
                json!({
                    "onCallDutyPolicyId": policy, "name": name, "order": order,
                    "escalateAfterInMinutes": 5,
                }),
            )
            .await?,
        );
    }
    for (table, rule, more) in [
        ("User", 0, json!({ "userId": bo })),
        (
            "Schedule",
            0,
            json!({ "onCallDutyPolicyScheduleId": weekly }),
        ),
        ("Team", 1, json!({ "teamId": team })),
        (
            "Schedule",
            1,
            json!({ "onCallDutyPolicyScheduleId": weekly, "pageNextInRotation": true }),
        ),
        // Saved without a person, team or schedule: they page nobody.
        ("User", 2, json!({})),
        ("Team", 2, json!({})),
        ("Schedule", 2, json!({})),
    ] {
        let mut link = json!({
            "onCallDutyPolicyId": policy, "onCallDutyPolicyEscalationRuleId": rules[rule],
        });
        if let (Some(link), Some(more)) = (link.as_object_mut(), more.as_object()) {
            link.extend(more.clone());
        }
        make(
            &pool,
            &format!("OnCallDutyPolicyEscalationRule{table}"),
            PROJECT_A,
            link,
        )
        .await?;
    }
    let mcp = mcp(&pool, client, "")?;
    let member = &mcp.keys.member_a;

    let policies = mcp
        .read(member, "query_on_call_policies", json!({}))
        .await?;
    let rows = lines(&policies);
    assert_eq!(field(&rows, "name"), ["Primary", "Second"], "{policies}");
    assert_eq!(
        rows[0].split_once("escalationChain=").map(|(_, chain)| chain),
        Some("1. First: users [Bo Berg], schedules [Weekly] (escalates after 5m) | 2. Then: teams [Payments], schedules [Weekly (next in rotation: the person after whoever is on call, passing over anyone away)] (escalates after 5m) | 3. Last: no targets (escalates after 5m)")
    );
    assert!(rows[1].ends_with("escalationChain=No escalation rules configured"));
    let old = mcp
        .read(
            member,
            "query_on_call_policies",
            json!({ "onCallPolicyId": archived }),
        )
        .await?;
    assert!(
        lines(&old)[0].starts_with("This on-call policy is archived, so it pages no one"),
        "{old}"
    );

    // Who is on call now, in every schedule, then for the policy's rules.
    let on_call = mcp.read(member, "get_on_call_status", json!({})).await?;
    let rows = lines(&on_call);
    assert_eq!(
        field(&rows, "source"),
        ["Schedule 'Nights'", "Schedule 'Weekly'"],
        "{on_call}"
    );
    assert_eq!(
        field(&rows, "onCallNow"),
        ["No one is on call", "Ana Silva"]
    );
    assert_eq!(field(&rows, "nextUp"), ["Bo Berg"]);
    assert_eq!(
        on_call["citation"]["label"],
        json!("On-call now (1 responder)")
    );
    let for_policy = mcp
        .read(
            member,
            "get_on_call_status",
            json!({ "onCallPolicyId": policy }),
        )
        .await?;
    let rows = lines(&for_policy);
    assert_eq!(
        field(&rows, "onCallNow"),
        [
            "Bo Berg",
            "Ana Silva",
            "All members of 'Payments'",
            "The person after Ana Silva in the rotation"
        ],
        "{for_policy}"
    );
    assert_eq!(
        field(&rows, "source")[3],
        "Rule 2 \u{2014} next in rotation of schedule 'Weekly'"
    );

    // The pages of the last day: the policy's, and one with no policy; a test page is none.
    let page = |more: Value| {
        let mut fields = json!({
            "status": "Execution Completed", "statusMessage": "Done.",
            "userNotificationEventType": "Incident Created",
            "createdAt": iso(now - Duration::hours(1)),
        });
        if let (Some(fields), Some(more)) = (fields.as_object_mut(), more.as_object()) {
            fields.extend(more.clone());
        }
        fields
    };
    let paged = make(
        &pool,
        "OnCallDutyPolicyExecutionLog",
        PROJECT_A,
        page(json!({
            "onCallDutyPolicyId": policy, "triggeredByUserId": bo,
            "lastExecutedEscalationRuleOrder": 2, "acknowledgedByUserId": USER,
        })),
    )
    .await?;
    for more in [
        // An older version of this server wrote 0 for a run that was on no level.
        json!({
            "triggeredByWorkflowName": "Night shift", "lastExecutedEscalationRuleOrder": 0,
            "createdAt": iso(now - Duration::hours(2)),
        }),
        json!({ "userNotificationEventType": "Test Page", "onCallDutyPolicyId": policy }),
        json!({ "onCallDutyPolicyId": policy, "createdAt": iso(now - Duration::days(3)) }),
    ] {
        make(&pool, "OnCallDutyPolicyExecutionLog", PROJECT_A, page(more)).await?;
    }
    let mut step_for_ana = String::new();
    for (user, status, acknowledged) in [
        (Some(USER), "Successfully Acknowledged", json!(iso(now))),
        (Some(bo), "Passed On", Value::Null),
        // A policy-level skip step naming no person must not appear in `notified`.
        (None, "Skipped", Value::Null),
    ] {
        let step = make(
            &pool,
            "OnCallDutyPolicyExecutionLogTimeline",
            PROJECT_A,
            page(json!({
                "onCallDutyPolicyId": policy,
                "onCallDutyPolicyExecutionLogId": paged,
                "alertSentToUserId": user,
                "status": status,
                "acknowledgedAt": acknowledged,
                "createdAt": iso(now - Duration::minutes(match user {
                    Some(u) if u == USER => 50,
                    Some(_) => 40,
                    None => 30,
                })),
            })),
        )
        .await?;
        if user == Some(USER) {
            step_for_ana = step;
        }
    }
    // Also seed a user with only `ReadProjectOnCallDutyPolicyExecutionLog` (no timeline read),
    // with one `UserOnCallLog` row of their own, so we verify the `UserOnCallLog` fallback note.
    let logs_only_user = "c4444444-4444-4444-8444-444444444444";
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug") VALUES ($1::uuid, 1, 'Cy Park', 'cy@example.com', 'cy-park')"#,
    )
    .bind(logs_only_user)
    .execute(&pool)
    .await?;
    for (user, status, acknowledged) in [
        (logs_only_user, "Completed", json!(iso(now))),
        (bo, "Passed On", Value::Null),
    ] {
        make(
            &pool,
            "UserOnCallLog",
            PROJECT_A,
            page(json!({
                "onCallDutyPolicyId": policy,
                "onCallDutyPolicyExecutionLogId": paged, "userId": user, "status": status,
                "onCallDutyPolicyExecutionLogTimelineId": step_for_ana, "acknowledgedAt": acknowledged,
                "createdAt": iso(now - Duration::minutes(if user == logs_only_user { 50 } else { 40 })),
            })),
        )
        .await?;
    }
    // Signed-in member sees every person reached by each page via
    // `OnCallDutyPolicyExecutionLogTimeline` (both Ana and Bo), never just their own rows (#14936).
    let pages = mcp
        .call_signed_in(MEMBER_TOKEN, "query_on_call_pages", json!({}))
        .await?
        .map_err(|failure| format!("{failure:?}"))?;
    let rows = lines(&pages);
    assert_eq!(
        field(&rows, "policy"),
        ["Primary", "Direct page (no on-call policy)"],
        "{pages}"
    );
    assert_eq!(
        field(&rows, "notified"),
        [
            "Ana Silva: Successfully Acknowledged (acknowledged), Bo Berg: Escalated",
            "No individual notifications recorded"
        ]
    );
    assert_eq!(field(&rows, "trigger"), ["Manually triggered by Bo Berg"]);
    assert_eq!(field(&rows, "startedBy"), ["Workflow: Night shift"]);
    assert_eq!(field(&rows, "escalatedToRuleOrder"), ["2"]);
    assert_eq!(field(&rows, "acknowledgedBy"), ["Ana Silva"]);
    assert_eq!(
        pages["citation"]["label"],
        json!("On-call pages, last 24h (2 found)")
    );

    // An API key with normal project permissions is NOT refused once a page was sent (#14936):
    // it gets every page and everyone reached under its permissions.
    let api_pages = mcp.read(member, "query_on_call_pages", json!({})).await?;
    let api_rows = lines(&api_pages);
    assert_eq!(
        field(&api_rows, "policy"),
        ["Primary", "Direct page (no on-call policy)"],
        "{api_pages}"
    );
    assert_eq!(
        field(&api_rows, "notified"),
        [
            "Ana Silva: Successfully Acknowledged (acknowledged), Bo Berg: Escalated",
            "No individual notifications recorded"
        ]
    );

    // An API key that can read `OnCallDutyPolicyExecutionLog` but NOT its timeline is NOT refused:
    // it gets the pages without the `notified` column and is told why (#14936).
    let logs_only_api = mcp
        .read(
            &mcp.keys.on_call_logs_only_a,
            "query_on_call_pages",
            json!({}),
        )
        .await?;
    let logs_only_rows = lines(&logs_only_api);
    assert_eq!(
        field(&logs_only_rows, "policy"),
        ["Primary", "Direct page (no on-call policy)"],
        "{logs_only_api}"
    );
    assert!(
        field(&logs_only_rows, "notified").is_empty(),
        "notified column should be omitted when timeline is unreadable: {logs_only_api}"
    );
    assert!(
        logs_only_api["data"]
            .as_str()
            .unwrap_or_default()
            .contains("Who was notified is omitted"),
        "expected explanation when notified column is omitted: {logs_only_api}"
    );

    // A signed-in user who cannot read the timeline falls back to their own `UserOnCallLog` rows,
    // is explicitly told only their own notifications are shown, and never sees the misleading
    // "No individual notifications recorded" on pages that did not notify them (#14936).
    let own_only = mcp
        .call_signed_in(ON_CALL_LOGS_ONLY_TOKEN, "query_on_call_pages", json!({}))
        .await?
        .map_err(|failure| format!("{failure:?}"))?;
    let own_rows = lines(&own_only);
    assert_eq!(
        field(&own_rows, "notified"),
        [
            "Cy Park: Completed (acknowledged)",
            "No notifications recorded for your account"
        ],
        "{own_only}"
    );
    assert!(
        own_only["data"]
            .as_str()
            .unwrap_or_default()
            .contains("Only your own notifications are shown"),
        "expected own-notifications-only note: {own_only}"
    );

    // A member for one label: the policy that carries it, and its pages.
    let labelled = &mcp.keys.storefront_member_a;
    let theirs = mcp
        .read(labelled, "query_on_call_policies", json!({}))
        .await?;
    assert_eq!(field(&lines(&theirs), "name"), ["Primary"], "{theirs}");
    let theirs = mcp
        .read(&mcp.keys.member_b, "query_on_call_pages", json!({}))
        .await?;
    assert_eq!(theirs["rowCount"], json!(0), "{theirs}");
    Ok(())
}

#[tokio::test]
async fn a_runbook_says_what_each_step_does_and_how_its_runs_went() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    ana(&pool).await?;
    let runbook = make(
        &pool,
        "Runbook",
        PROJECT_A,
        json!({
            "name": "Restart checkout", "isEnabled": true, "createdAt": "2026-05-14T10:00:00Z",
            "steps": [
                { "id": "b", "order": 2, "type": "Bash", "title": "Restart", "config": { "script": "systemctl restart checkout" }, "requireApprovalBeforeRunning": true },
                { "id": "a", "order": 1, "type": "Manual", "title": "Tell the team" },
            ],
        }),
    )
    .await?;
    make(
        &pool,
        "Runbook",
        PROJECT_A,
        json!({ "name": "Empty", "isEnabled": false, "steps": [], "createdAt": "2026-05-13T10:00:00Z" }),
    )
    .await?;
    make(
        &pool,
        "RunbookExecution",
        PROJECT_A,
        json!({
            "runbookId": runbook, "runbookNameSnapshot": "Restart checkout", "status": "Failed",
            "failureReason": "The unit was not found.", "triggeredByUserId": USER,
        }),
    )
    .await?;
    let mcp = mcp(&pool, client, "")?;
    let member = &mcp.keys.member_a;

    let listed = mcp.read(member, "query_runbooks", json!({})).await?;
    let rows = lines(&listed);
    assert_eq!(
        field(&rows, "name"),
        ["Restart checkout", "Empty"],
        "{listed}"
    );
    assert_eq!(field(&rows, "stepCount"), ["2", "0"]);
    assert_eq!(field(&rows, "enabled"), ["true", "false"]);

    let one = mcp
        .read(member, "query_runbooks", json!({ "runbookId": runbook }))
        .await?;
    let rows = lines(&one);
    assert_eq!(
        field(&rows, "section"),
        ["runbook", "step", "step", "recent_execution"],
        "{one}"
    );
    assert_eq!(field(&rows, "title"), ["Tell the team", "Restart"]);
    assert!(
        rows[2].contains("instructions=Runs bash on a runner: systemctl restart checkout | requireApprovalBeforeRunning=true"),
        "{one}"
    );
    assert_eq!(field(&rows, "triggeredBy"), ["Ana Silva"]);
    assert_eq!(field(&rows, "failureReason"), ["The unit was not found."]);
    assert_eq!(
        one["citation"]["label"],
        json!("Runbook \"Restart checkout\" (2 steps)")
    );
    let theirs = mcp
        .read(
            &mcp.keys.member_b,
            "query_runbooks",
            json!({ "runbookId": runbook }),
        )
        .await?;
    assert_eq!(theirs["data"], json!("(no rows found)"));

    // An approval that is written after a step is said where a run asks for it.
    let older = make(
        &pool,
        "Runbook",
        PROJECT_A,
        json!({
            "name": "Fail over", "isEnabled": true,
            "steps": [
                { "id": "a", "order": 1, "type": "Bash", "title": "Check", "requireApproval": true },
                { "id": "b", "order": 2, "type": "Bash", "title": "Fail over", "requireApproval": true },
            ],
        }),
    )
    .await?;
    let one = mcp
        .read(member, "query_runbooks", json!({ "runbookId": older }))
        .await?;
    let rows = lines(&one);
    assert_eq!(
        field(&rows, "title"),
        ["Check", "Fail over", "Approve the result"],
        "{one}"
    );
    assert_eq!(field(&rows, "requireApprovalBeforeRunning"), ["true"]);
    assert!(
        rows[2].contains("requireApprovalBeforeRunning=true"),
        "{one}"
    );
    Ok(())
}
