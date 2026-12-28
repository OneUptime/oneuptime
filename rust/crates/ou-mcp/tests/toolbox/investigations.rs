//! OneUptime AI's investigation of an incident or an alert: the runs that investigated it, the
//! latest first, and the analysis the latest finished one posted - of a record the caller sees.

use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::harness::{insert_row, iso, lines, record, TestResult, DASHBOARD, PROJECT_A};
use crate::responses::{id, seeded};

const TOOL: &str = "get_ai_investigation";

/// The heading the server's investigations open their analysis with (`AI_ROOT_CAUSE_HEADING`).
const HEADING: &str = "AI \u{2014} Automated Root Cause Analysis";

fn ago(minutes: i64) -> DateTime<Utc> {
    Utc::now() - Duration::minutes(minutes)
}

/// An investigation run of project A, of the incident or alert `subject` names, queued `queued`
/// minutes ago, with `more`: its ID.
async fn run(
    pool: &PgPool,
    subject: (&str, &str),
    status: &str,
    queued: i64,
    more: Value,
) -> Result<String, Box<dyn std::error::Error>> {
    let (column, subject_id) = subject;
    let mut row = record(
        PROJECT_A,
        json!({
            "runType": "Investigation", "status": status, "createdAt": iso(ago(queued)),
            column: subject_id,
        }),
    );
    if let (Some(row), Some(more)) = (row.as_object_mut(), more.as_object()) {
        row.extend(more.clone());
    }
    let id = row["_id"].as_str().unwrap_or_default().to_owned();
    insert_row(pool, "AIRun", row).await?;
    Ok(id)
}

/// The analysis `run_id` posted to the incident `incident`, `minutes` ago.
async fn posted(
    pool: &PgPool,
    incident: &str,
    run_id: Option<&str>,
    minutes: i64,
    analysis: &str,
) -> TestResult {
    insert_row(
        pool,
        "IncidentFeed",
        record(
            PROJECT_A,
            json!({
                "incidentId": incident, "aiRunId": run_id, "feedInfoInMarkdown": analysis,
                "incidentFeedEventType": "RootCause", "displayColor": "#000000",
                "createdAt": iso(ago(minutes)),
            }),
        ),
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
async fn an_investigation_is_read_of_an_incident_or_alert_the_caller_sees() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let mcp = seeded(&pool, client).await?;
    let member = &mcp.keys.member_a;
    let checkout = id("Checkout is down");
    let private = id("Customer data was copied");
    let theirs = id("Another project's checkout is down");
    let disk = id("Disk is 90% full");
    let queue = id("Queue is growing");

    // Incident #41: a run that failed, then one that finished and posted its analysis; a chat
    // about it and another incident's run are no investigation of it.
    run(
        &pool,
        ("triggeredByIncidentId", checkout.as_str()),
        "Error",
        90,
        json!({ "errorMessage": "The model did not answer", "attemptCount": 2 }),
    )
    .await?;
    let finished = run(
        &pool,
        ("triggeredByIncidentId", checkout.as_str()),
        "Completed",
        30,
        json!({
            "analysisTldr": "The 14:02 release exhausted the connection pool",
            "startedAt": iso(ago(29)), "completedAt": iso(ago(20)), "attemptCount": 1,
            "humanVerdict": "Confirmed",
        }),
    )
    .await?;
    run(
        &pool,
        ("triggeredByIncidentId", checkout.as_str()),
        "Completed",
        10,
        json!({ "runType": "Chat" }),
    )
    .await?;
    run(
        &pool,
        ("triggeredByIncidentId", private.as_str()),
        "Completed",
        10,
        json!({}),
    )
    .await?;
    let analysis =
        format!("## {HEADING}\nThe pool ran out after the release; ops@example.com was paged.");
    posted(&pool, &checkout, Some(finished.as_str()), 19, &analysis).await?;

    let answer = mcp
        .read(member, TOOL, json!({ "incidentId": checkout }))
        .await?;
    let data = answer["data"].as_str().unwrap_or_default();
    let mut parts = data.split("\n\n");
    assert_eq!(
        parts.next(),
        Some("The latest investigation COMPLETED and posted the root cause analysis below. Use and cite it instead of re-deriving the analysis from raw telemetry (verify against current telemetry only where the user asks you to)."),
        "{data}"
    );
    let rows = lines(&json!({ "data": parts.next().unwrap_or_default() }));
    assert_eq!(field(&rows, "runId")[0], finished, "{data}");
    assert_eq!(field(&rows, "status"), ["Completed", "Error"]);
    assert_eq!(
        field(&rows, "analysisTldr"),
        ["The 14:02 release exhausted the connection pool"]
    );
    assert_eq!(field(&rows, "errorMessage"), ["The model did not answer"]);
    assert_eq!(field(&rows, "attemptCount"), ["1", "2"]);
    assert_eq!(field(&rows, "humanVerdict"), ["Confirmed"]);
    assert_eq!(field(&rows, "completedAt").len(), 1);
    // The analysis, as posted, its personal data hidden.
    let posted_part = parts.next().unwrap_or_default();
    assert!(
        posted_part.starts_with(&format!(
            "--- Posted root cause analysis (run {finished}) ---\n## {HEADING}\nThe pool ran out after the release; "
        )),
        "{posted_part}"
    );
    assert!(!posted_part.contains("ops@example.com"), "{posted_part}");
    assert_eq!(answer["rowCount"], json!(2));
    assert!(answer["redactionCount"].as_u64().unwrap_or_default() >= 1);
    assert_eq!(
        answer["citation"]["label"],
        json!("AI investigation for Incident #41 (2 runs)")
    );
    assert_eq!(
        answer["citation"]["url"],
        json!(format!("{DASHBOARD}/{PROJECT_A}/incidents/{checkout}"))
    );

    // A private incident the member is not on, and another project's incident, are not found,
    // and nothing of their runs is read; the project's owner reads the private one's.
    for incident in [&private, &theirs] {
        let hidden = mcp
            .read(member, TOOL, json!({ "incidentId": incident }))
            .await?;
        assert_eq!(
            hidden["data"],
            json!("Error: incident not found (or you do not have access to it).")
        );
        assert_eq!(
            hidden["citation"],
            json!({ "label": "AI investigation (subject not found)" })
        );
    }
    let owner = mcp
        .read(&mcp.keys.owner_a, TOOL, json!({ "incidentId": private }))
        .await?;
    assert_eq!(
        owner["citation"]["label"],
        json!("AI investigation for Incident #44 (1 run)")
    );
    assert!(
        owner["data"].as_str().unwrap_or_default().starts_with(
            "The latest investigation COMPLETED, but no posted analysis could be found on the timeline."
        ),
        "{owner}"
    );
    assert_eq!(
        mcp.read(&mcp.keys.member_b, TOOL, json!({ "incidentId": checkout }))
            .await?["data"],
        json!("Error: incident not found (or you do not have access to it).")
    );

    // Alert #7 has no run: why it may not have started. Alert #8 waits on an AI rule: until
    // when.
    let none = mcp.read(member, TOOL, json!({ "alertId": disk })).await?;
    assert_eq!(
        none["data"],
        json!("No AI investigation runs exist for Alert #7. The automatic gates may have skipped it (severity floor, dedupe window, the project's automatic-investigation setting being off, or the daily AI budget). You can offer to start one with start_investigation.")
    );
    assert_eq!(
        none["citation"]["label"],
        json!("AI investigation for Alert #7 (none found)")
    );
    assert_eq!(
        none["citation"]["url"],
        json!(format!("{DASHBOARD}/{PROJECT_A}/alerts/{disk}"))
    );
    let created: DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "createdAt" FROM "Alert" WHERE "_id" = $1"#)
            .bind(Uuid::parse_str(&queue)?)
            .fetch_one(&pool)
            .await?;
    let until = created + Duration::minutes(15);
    sqlx::query(r#"UPDATE "Alert" SET "aiInvestigationWaitUntil" = $1 WHERE "_id" = $2"#)
        .bind(until)
        .bind(Uuid::parse_str(&queue)?)
        .execute(&pool)
        .await?;
    let waiting = mcp.read(member, TOOL, json!({ "alertId": queue })).await?;
    assert_eq!(
        waiting["data"],
        json!(format!(
            "No AI investigation has started for Alert #8 yet: an AI rule makes OneUptime AI wait 15 minutes after it was created, and investigate it at {} only if it is still open then. If the user wants the investigation now, offer to start it with start_investigation, which starts it at once.",
            iso(until)
        ))
    );

    // A run still queued, then one running, are said to be; a failed one says why; an
    // inconclusive analysis is said to be.
    run(
        &pool,
        ("triggeredByAlertId", disk.as_str()),
        "Completed",
        50,
        json!({ "analysisTldr": "The evidence was inconclusive" }),
    )
    .await?;
    let queued = run(
        &pool,
        ("triggeredByAlertId", disk.as_str()),
        "Queued",
        5,
        json!({}),
    )
    .await?;
    let note = |answer: &Value| {
        answer["data"]
            .as_str()
            .unwrap_or_default()
            .split("\n\n")
            .next()
            .unwrap_or_default()
            .to_owned()
    };
    let read = mcp.read(member, TOOL, json!({ "alertId": disk })).await?;
    assert_eq!(
        note(&read),
        "The latest investigation is still QUEUED \u{2014} no worker has claimed it yet. Check again shortly with get_ai_investigation. NOTE: the investigation reported the evidence was INCONCLUSIVE \u{2014} it was posted in quiet mode (timeline only, no loud workspace notification). Be honest about that uncertainty."
    );
    for (status, said) in [
        ("WaitingForApproval", "The latest investigation is still RUNNING \u{2014} its analysis has not been posted yet. Check again in a minute or two."),
        ("Stale", "The latest investigation did NOT produce an analysis (status: Stale). It stopped answering"),
    ] {
        sqlx::query(r#"UPDATE "AIRun" SET "status" = $1, "errorMessage" = 'It stopped answering' WHERE "_id" = $2"#)
            .bind(status)
            .bind(Uuid::parse_str(&queued)?)
            .execute(&pool)
            .await?;
        let read = mcp.read(member, TOOL, json!({ "alertId": disk })).await?;
        assert!(note(&read).starts_with(said), "{status}: {read}");
    }

    // Neither, or both, is told so; an ID that is none is refused.
    for arguments in [
        json!({}),
        json!({ "incidentId": checkout, "alertId": disk }),
    ] {
        let told = mcp.read(member, TOOL, arguments).await?;
        assert_eq!(
            told["data"],
            json!("Error: pass exactly one of incidentId or alertId \u{2014} an investigation belongs to a single incident OR a single alert.")
        );
        assert_eq!(
            told["citation"],
            json!({ "label": "AI investigation (invalid arguments)" })
        );
    }
    assert_eq!(
        mcp.refusal(member, TOOL, json!({ "incidentId": "INC-41" })).await?,
        (
            400,
            "incidentId \"INC-41\" is not a valid ID: it is a UUID like \"550e8400-e29b-41d4-a716-446655440000\".".to_owned()
        )
    );

    // Whoever may not read AI runs reads none.
    assert_eq!(
        mcp.refusal(
            &mcp.keys.incidents_a,
            TOOL,
            json!({ "incidentId": checkout })
        )
        .await?,
        (403, format!("Permission denied for tool: {TOOL}"))
    );
    Ok(())
}
