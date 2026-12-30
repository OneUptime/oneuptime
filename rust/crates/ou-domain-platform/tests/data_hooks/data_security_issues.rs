//! `DataSecurityIssue`: a person accepts a risk with a reason and a date, marks an issue resolved,
//! or says it is none - through the columns they may write, OneUptime recording the rest - and the
//! timeline, the issue's alert and the project's evaluation follow.

use crate::support::{
    admin, new_id, oneuptime, person, refusal, Harness, TestResult, ADA, PROJECT,
};
use chrono::{Duration, SecondsFormat, Utc};
use serde_json::{json, Value};

/// An open issue of a store of the project, with a proposal of OneUptime AI's waiting; its id.
async fn issue(h: &Harness) -> TestResult<String> {
    let (store, issue) = (new_id(), new_id());
    h.exec(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind") VALUES ($1::uuid, 1, $2::uuid, 'Orders', $1, 'PostgreSQL')"#,
        &[&store, PROJECT],
    )
    .await?;
    h.exec(
        r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId", "title", "severity", "status") VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $1, 'no-backups', 'It has no backups', 'High', 'Open')"#,
        &[&issue, PROJECT, &store],
    )
    .await?;
    Ok(issue)
}

async fn timeline(h: &Harness, issue: &str) -> TestResult<Vec<(String, String)>> {
    Ok(sqlx::query_as(
        r#"SELECT "dataSecurityIssueFeedEventType", "feedInfoInMarkdown" FROM "DataSecurityIssueFeed" WHERE "dataSecurityIssueId" = $1::uuid ORDER BY "createdAt""#,
    )
    .bind(issue)
    .fetch_all(&h.pool)
    .await?)
}

/// An issue is assigned to one of the project's people.
async fn ada_joins(h: &Harness) -> TestResult {
    h.exec(
        r#"INSERT INTO "TeamMember" ("version", "projectId", "userId", "hasAcceptedInvitation") VALUES (1, $1::uuid, $2::uuid, true)"#,
        &[PROJECT, ADA],
    )
    .await?;
    Ok(())
}

async fn change(h: &Harness, issue: &str, data: Value) -> Result<u64, ou_db_pg::DbError> {
    let member = person(ADA, &["SecurityMember"]);
    h.update("DataSecurityIssue", issue, data, &member).await
}

#[tokio::test]
async fn a_risk_is_accepted_by_who_says_why_and_until_when() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let id = issue(&h).await?;
    let in_days = |days: i64| {
        (Utc::now() + Duration::days(days)).to_rfc3339_opts(SecondsFormat::Millis, true)
    };
    for (data, message) in [
        (
            json!({ "status": "Accepted", "acceptedUntil": in_days(30) }),
            "Say why the risk is accepted.",
        ),
        (
            json!({ "status": "Accepted", "acceptedReason": "x", "acceptedUntil": in_days(400) }),
            "A risk can be accepted for at most a year; accept it again when it expires.",
        ),
        (
            json!({ "acceptedReason": "x" }),
            "Accept the risk by setting the issue's status to Accepted, with a reason and an expiry date.",
        ),
        (
            json!({ "status": "Fixed" }),
            "An issue is Open, Accepted, Resolved or Not an issue.",
        ),
    ] {
        assert_eq!(refusal(change(&h, &id, data).await), message);
    }
    let until = in_days(30);
    change(
        &h,
        &id,
        json!({ "status": "Accepted", "acceptedReason": " Rebuilt nightly ", "acceptedUntil": until }),
    )
    .await?;
    let row = h.row("DataSecurityIssue", &id).await?;
    assert_eq!(row["status"], "Accepted");
    assert_eq!(row["acceptedReason"], "Rebuilt nightly");
    assert_eq!(row["acceptedByUserId"], ADA);
    let lines = timeline(&h, &id).await?;
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].0, "Accepted");
    assert!(
        lines[0].1.starts_with("The risk was accepted until **")
            && lines[0].1.ends_with("**: Rebuilt nightly"),
        "{}",
        lines[0].1
    );
    // Nothing to check again: the risk stands.
    assert!(h.jobs().await?.is_empty());

    // Opened again: who accepted it is nobody's to keep, and the store is checked again.
    change(&h, &id, json!({ "status": "Open" })).await?;
    let row = h.row("DataSecurityIssue", &id).await?;
    for column in [
        "acceptedReason",
        "acceptedUntil",
        "acceptedByUserId",
        "resolution",
    ] {
        assert!(row[column].is_null(), "{column}");
    }
    assert_eq!(h.jobs().await?.len(), 1);
    assert_eq!(
        timeline(&h, &id)
            .await?
            .last()
            .map(|(_, line)| line.clone()),
        Some("Status changed from **Accepted** to **Open**.".to_string())
    );
    Ok(())
}

#[tokio::test]
async fn an_issue_marked_resolved_is_checked_again_and_asks_nothing_more() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let id = issue(&h).await?;
    let proposal = new_id();
    h.exec(
        r#"INSERT INTO "DataSecurityAiProposal" ("_id", "version", "projectId", "dataSecurityIssueId", "kind", "work", "safety", "title", "planKey", "planFingerprint", "autonomy", "status") VALUES ($1::uuid, 1, $2::uuid, $3::uuid, 'AddScrubRule', 'x', 'x', 'x', $1, 'x', 'x', 'Proposed')"#,
        &[&proposal, PROJECT, &id],
    )
    .await?;
    change(&h, &id, json!({ "status": "Resolved" })).await?;
    let row = h.row("DataSecurityIssue", &id).await?;
    assert_eq!(row["resolution"], "ResolvedByPerson");
    assert_eq!(row["resolutionDetails"]["userId"], ADA);
    assert!(!row["resolvedAt"].is_null() && !row["recheckRequestedAt"].is_null());
    assert_eq!(
        timeline(&h, &id).await?,
        vec![(
            "RecheckRequested".to_string(),
            "Marked resolved. The store is being checked again; the issue opens again if its check still fails.".to_string()
        )]
    );
    let jobs = h.jobs().await?;
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].1["jobName"], "DataSecurity:EvaluateProject");
    // No check passed, so nothing is proven; nor is anything still asked.
    let row = h.row("DataSecurityAiProposal", &proposal).await?;
    assert_eq!(row["status"], "Expired");
    assert!(row["verifiedAt"].is_null());
    Ok(())
}

#[tokio::test]
async fn an_issue_a_person_closes_ends_its_alert_and_one_that_stays_open_does_not() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let id = issue(&h).await?;
    h.raise_alert(&id).await?;
    let ends = |why: &str| (id.clone(), why.to_string());
    let until = (Utc::now() + Duration::days(30)).to_rfc3339_opts(SecondsFormat::Millis, true);
    for (data, ended) in [
        // Nothing closes: it is open already.
        (json!({ "status": "Open" }), vec![]),
        (
            json!({ "status": "Accepted", "acceptedReason": "Public", "acceptedUntil": until }),
            vec![ends("its risk was accepted")],
        ),
        (json!({ "status": "Open" }), vec![]),
        (
            json!({ "status": "Not an issue", "notAnIssueReason": "Test data" }),
            vec![ends("it was marked not an issue")],
        ),
        (
            json!({ "status": "Resolved" }),
            vec![ends("it was marked resolved")],
        ),
    ] {
        h.clear_jobs().await?;
        change(&h, &id, data.clone()).await?;
        assert_eq!(h.ended_alerts().await?, ended, "{data}");
    }
    Ok(())
}

#[tokio::test]
async fn an_issue_that_is_none_says_why_and_an_assignment_is_said() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let id = issue(&h).await?;
    change(
        &h,
        &id,
        json!({ "status": "Not an issue", "notAnIssueReason": "Test data" }),
    )
    .await?;
    ada_joins(&h).await?;
    change(&h, &id, json!({ "assignedToUserId": ADA })).await?;
    assert_eq!(
        timeline(&h, &id).await?,
        vec![
            (
                "StatusChanged".to_string(),
                "Marked not an issue: Test data".to_string()
            ),
            (
                "AssigneeChanged".to_string(),
                "The issue was assigned.".to_string()
            ),
        ]
    );
    // OneUptime's own writes are the reconciler's, which says what it did itself.
    h.update(
        "DataSecurityIssue",
        &id,
        json!({ "status": "Open" }),
        &oneuptime(),
    )
    .await?;
    assert_eq!(timeline(&h, &id).await?.len(), 2);
    assert_eq!(h.row("DataSecurityIssue", &id).await?["status"], "Open");
    // A person writes an issue's status alone: never how it resolved.
    let refused = h
        .update(
            "DataSecurityIssue",
            &id,
            json!({ "resolution": "FixedInCode" }),
            &admin(),
        )
        .await;
    assert!(refused.is_err());
    Ok(())
}

/// Given to a person or to a team, an issue is taken from the other, whoever writes it and
/// whichever name the write has for them.
#[tokio::test]
async fn an_issue_is_one_persons_or_one_teams() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    ada_joins(&h).await?;
    let nights = new_id();
    h.exec(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1::uuid, 1, $2::uuid, 'Nights', $1)"#,
        &[&nights, PROJECT],
    )
    .await?;
    let id = issue(&h).await?;
    let (assigned, unassigned) = (
        Some("The issue was assigned."),
        Some("The issue was unassigned."),
    );
    for (data, person, team, said) in [
        (
            json!({ "assignedToUserId": ADA }),
            json!(ADA),
            json!(null),
            assigned,
        ),
        (
            json!({ "assignedToTeamId": nights }),
            json!(null),
            json!(nights),
            assigned,
        ),
        (
            json!({ "assignedToTeam": { "_id": nights } }),
            json!(null),
            json!(nights),
            None,
        ),
        (
            json!({ "assignedToUser": { "_id": ADA } }),
            json!(ADA),
            json!(null),
            assigned,
        ),
        // A write that names both keeps both, and one that only clears one leaves the other.
        (
            json!({ "assignedToUserId": ADA, "assignedToTeamId": nights }),
            json!(ADA),
            json!(nights),
            assigned,
        ),
        (
            json!({ "assignedToTeamId": null }),
            json!(ADA),
            json!(null),
            assigned,
        ),
        (
            json!({ "assignedToUser": null }),
            json!(null),
            json!(null),
            unassigned,
        ),
        (
            json!({ "assignedToTeamId": null }),
            json!(null),
            json!(null),
            None,
        ),
    ] {
        let before = timeline(&h, &id).await?.len();
        change(&h, &id, data.clone()).await?;
        let row = h.row("DataSecurityIssue", &id).await?;
        assert_eq!(row["assignedToUserId"], person, "{data}");
        assert_eq!(row["assignedToTeamId"], team, "{data}");
        let lines = timeline(&h, &id).await?.split_off(before);
        let lines: Vec<&str> = lines.iter().map(|(_, line)| line.as_str()).collect();
        assert_eq!(lines, Vec::from_iter(said), "{data}");
    }

    // What OneUptime itself writes is held to it, too.
    change(&h, &id, json!({ "assignedToUserId": ADA })).await?;
    let to_nights = json!({ "assignedToTeamId": nights });
    h.update("DataSecurityIssue", &id, to_nights, &oneuptime())
        .await?;
    let row = h.row("DataSecurityIssue", &id).await?;
    assert_eq!(row["assignedToUserId"], json!(null));
    assert_eq!(row["assignedToTeamId"], json!(nights));
    Ok(())
}
