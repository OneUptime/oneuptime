use super::outcome_reads::{CountedRow, OutcomeRows};
use super::*;
use crate::ai_outcomes_data_security::DataSecurityOutcomeRows;
use chrono::{DateTime, Duration, TimeZone, Utc};
use ou_ai::activity_insights::Subject;
use ou_ai::investigation_card::SubjectKind;
use ou_db_pg::PgRow;
use serde_json::{json, Value};
use std::collections::HashMap;

fn now() -> DateTime<Utc> {
    let now = Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0);
    now.single().unwrap_or_default()
}

/// So many hours into a week of the window.
fn at(week: i64, hours: i64) -> String {
    iso(outcomes_window_start(now()) + Duration::weeks(week) + Duration::hours(hours))
}

fn row(columns: &Value) -> PgRow {
    columns.as_object().cloned().unwrap_or_default()
}

/// The rows of a part, from what the database holds of them.
fn part(part: OutcomePart, rows: &[Value]) -> (OutcomePart, Vec<CountedRow>) {
    let task = json!({
        "_id": "run", "createdAt": at(1, 2), "runType": "CodeFix", "triggeredByIncidentId": "inc-1",
    });
    let tasks = HashMap::from([("run".to_string(), row(&task))]);
    let rows = rows.iter();
    let rows = rows.filter_map(|columns| CountedRow::of(part, row(columns), &tasks));
    (part, rows.collect())
}

fn all(parts: Vec<(OutcomePart, Vec<CountedRow>)>) -> OutcomeRows {
    OutcomeRows {
        parts,
        ..OutcomeRows::default()
    }
}

fn answer(rows: &OutcomeRows) -> Value {
    build_outcomes(now(), rows, true, &DataSecurityOutcomeRows::default())
}

/// What each week of an answer that counted anything says under these names.
fn weeks(answer: &Value, names: &[&str]) -> Vec<(usize, Vec<u64>)> {
    let weeks = answer["weeks"].as_array().cloned().unwrap_or_default();
    let counts = |week: &Value| -> Vec<u64> {
        let counts = names.iter().map(|name| week[*name].as_u64());
        counts.map(Option::unwrap_or_default).collect()
    };
    let weeks = weeks.iter().map(counts).enumerate();
    weeks
        .filter(|(_, counts)| counts.iter().any(|count| *count > 0))
        .collect()
}

#[test]
fn the_window_is_twelve_weeks_of_days_that_end_with_today() {
    let start = outcomes_window_start(now());
    assert_eq!(iso(start), "2026-03-24T00:00:00.000Z");
    let a_moment = Duration::milliseconds(1);
    let end = start + Duration::weeks(12);
    assert_eq!(outcomes_week_index(start, start), Some(0));
    assert_eq!(outcomes_week_index(start, start - a_moment), None);
    assert_eq!(outcomes_week_index(start, end - a_moment), Some(11));
    assert_eq!(outcomes_week_index(start, end), None);
    assert!(is_in_outcomes_window(now(), now()));
    assert!(!is_in_outcomes_window(now(), start - a_moment));

    let answer = answer(&OutcomeRows::default());
    let weeks = answer["weeks"].as_array().cloned().unwrap_or_default();
    assert_eq!(weeks.len(), 12);
    assert_eq!(weeks[0]["weekStart"], "2026-03-24");
    assert_eq!(weeks[11]["weekStart"], "2026-06-09");
}

#[test]
fn every_row_counts_under_one_outcome_in_the_week_it_was_made() {
    let page = |id: &str, made: String, outcome: Value| {
        json!({
            "_id": id, "createdAt": made, "aiHoldOutcome": outcome,
            "triggeredByIncidentId": "inc-1",
        })
    };
    let fix = |id: &str, made: String, status: &str| json!({ "_id": id, "createdAt": made, "verificationStatus": status, "alertId": "alt-1" });
    let pull_request = |id: &str, made: String, status: &str, check: Value| {
        json!({
            "_id": id, "createdAt": made, "productionStatus": status, "productionCheck": check,
        })
    };
    let investigation = |id: &str, made: String, verdict: Value, grade: Value| {
        json!({
            "_id": id, "createdAt": made, "humanVerdict": verdict, "autoGrade": grade,
            "triggeredByIncidentId": "inc-1",
        })
    };
    let answer = answer(&all(vec![
        part(
            OutcomePart::Pages,
            &[
                page("p1", at(0, 0), json!("Resolved by AI")),
                page("p2", at(0, 1), json!("Recovered on its own")),
                page("p3", at(1, 0), json!("Handled by a person")),
                page("p4", at(1, 1), json!("Handed off")),
                page("p5", at(11, 0), json!("Hold time ran out")),
                page("p6", at(11, 1), json!("Page now pressed")),
                page("still held", at(11, 2), json!("Holding")),
                page("not known here", at(11, 3), json!("Something else")),
                page("nothing yet", at(11, 4), Value::Null),
                page("before", at(0, -1), json!("Resolved by AI")),
                page("after", at(12, 0), json!("Holding")),
            ],
        ),
        part(
            OutcomePart::RemediationFixes,
            &[
                fix("f1", at(0, 1), "Verified"),
                fix("f2", at(0, 2), "Failed"),
                fix("f3", at(1, 1), "Pending"),
                fix("f4", at(1, 2), "Skipped"),
                fix("not known here", at(1, 3), "Something else"),
            ],
        ),
        part(
            OutcomePart::PullRequestFixes,
            &[
                pull_request("r1", at(0, 3), "Verified", json!("Recurrence")),
                // Watched since before the check was kept: an exception's.
                pull_request("r2", at(1, 4), "Regressed", Value::Null),
                pull_request("r3", at(1, 5), "Watching", json!("Telemetry")),
                pull_request("r4", at(2, 1), "AwaitingDeploy", json!("Telemetry")),
                pull_request("r5", at(2, 2), "Unverifiable", json!("Telemetry")),
                pull_request("not known here", at(2, 3), "Something else", Value::Null),
            ],
        ),
        part(
            OutcomePart::RootCauses,
            &[
                // What a person says counts before the grade.
                investigation("i1", at(0, 1), json!("Confirmed"), json!("Mismatch")),
                investigation("i2", at(0, 2), json!("Rejected"), json!("Match")),
                investigation("i3", at(1, 1), Value::Null, json!("Match")),
                investigation("i4", at(1, 2), Value::Null, json!("Partial")),
                investigation("i5", at(2, 1), Value::Null, json!("Mismatch")),
                investigation("i6", at(2, 2), json!("Something else"), json!("Partial")),
                investigation("not judged", at(2, 3), Value::Null, Value::Null),
            ],
        ),
    ]));

    assert_eq!(
        answer["pages"],
        json!({
            "resolvedByAi": 1, "recoveredOnItsOwn": 1, "handledByPerson": 1, "handedOff": 1,
            "holdTimeRanOut": 1, "pageNowPressed": 1, "holding": 1,
        })
    );
    assert_eq!(
        answer["remediationFixes"],
        json!({ "verified": 1, "failed": 1, "pending": 1, "skipped": 1 })
    );
    let one_each = json!({
        "verified": 1, "regressed": 1, "watching": 1, "awaitingDeploy": 1, "unverifiable": 1,
    });
    assert_eq!(answer["pullRequestFixes"], one_each);
    // The most checked first, by name among equals.
    let kind = |check: &str, counts: [u64; 5]| {
        json!({
            "check": check, "verified": counts[0], "regressed": counts[1],
            "watching": counts[2], "awaitingDeploy": counts[3], "unverifiable": counts[4],
        })
    };
    assert_eq!(
        answer["pullRequestFixKinds"],
        json!([
            kind("Exception", [0, 1, 0, 0, 0]),
            kind("Recurrence", [1, 0, 0, 0, 0]),
            kind("Telemetry", [0, 0, 1, 1, 1]),
        ])
    );
    assert_eq!(
        answer["rootCauses"],
        json!({
            "confirmed": 2, "partial": 2, "wrong": 2, "judgedByPeople": 2, "completed": 7,
        })
    );

    // A page still held counts in no week yet, nor does a fix nobody could check.
    assert_eq!(
        weeks(&answer, &["pagesHeld", "pagesAvoided"]),
        [(0, vec![2, 1]), (1, vec![2, 0]), (11, vec![2, 0])]
    );
    assert_eq!(
        weeks(&answer, &["fixesChecked", "fixesVerified"]),
        [(0, vec![3, 2]), (1, vec![1, 0])]
    );
    assert_eq!(
        weeks(&answer, &["rootCausesJudged", "rootCausesConfirmed"]),
        [(0, vec![2, 1]), (1, vec![2, 1]), (2, vec![2, 0])]
    );
}

#[test]
fn a_part_that_may_not_be_read_is_null_and_one_without_rows_is_zeros() {
    let denied = build_outcomes(
        now(),
        &OutcomeRows::default(),
        false,
        &DataSecurityOutcomeRows::default(),
    );
    for name in [
        "pages",
        "remediationFixes",
        "pullRequestFixes",
        "pullRequestFixKinds",
        "rootCauses",
        "models",
    ] {
        assert!(denied[name].is_null(), "{name}: {denied}");
    }

    let nothing = OutcomePart::ALL.map(|of| part(of, &[]));
    let nothing = answer(&all(Vec::from(nothing)));
    assert_eq!(nothing["pages"]["holding"], 0);
    assert_eq!(nothing["remediationFixes"]["verified"], 0);
    assert_eq!(nothing["pullRequestFixes"]["watching"], 0);
    assert_eq!(nothing["pullRequestFixKinds"], json!([]));
    assert_eq!(nothing["rootCauses"]["completed"], 0);
    assert_eq!(
        nothing["models"],
        json!({ "rootCauses": [], "fixes": [], "changes": [] })
    );
    assert_eq!(nothing["isPartial"], false);
}

#[test]
fn a_fix_counts_for_the_model_of_the_newest_investigation_before_it() {
    let investigation = |id: &str, made: String, about: (&str, &str), model: Value, grade: &str| {
        json!({
            "_id": id, "createdAt": made, about.0: about.1, "modelName": model, "autoGrade": grade,
        })
    };
    let incident = ("triggeredByIncidentId", "inc-1");
    let alert = ("triggeredByAlertId", "alt-1");
    let answer = answer(&all(vec![
        part(
            OutcomePart::RootCauses,
            &[
                investigation("a1", at(0, 1), incident, json!("model-a"), "Match"),
                // As many on the one as on the other: the model of the week before stays.
                investigation("a2", at(1, 1), incident, json!("model-a"), "Mismatch"),
                investigation("b1", at(1, 2), alert, json!("model-b"), "Match"),
                investigation("b2", at(2, 1), alert, json!(" model-b "), "Match"),
                // From before the model was kept.
                investigation("n1", at(2, 2), incident, Value::Null, "Match"),
                investigation("n2", at(2, 3), incident, json!(""), "Match"),
                investigation("n3", at(2, 4), incident, Value::Null, "Match"),
            ],
        ),
        part(
            OutcomePart::RemediationFixes,
            &[
                json!({ "_id": "f1", "createdAt": at(0, 2), "verificationStatus": "Verified",
                    "incidentId": "inc-1" }),
                // Nothing was investigated before it.
                json!({ "_id": "f2", "createdAt": at(0, 0), "verificationStatus": "Failed",
                    "incidentId": "inc-1" }),
                json!({ "_id": "f3", "createdAt": at(1, 3), "verificationStatus": "Failed",
                    "alertId": "alt-1" }),
            ],
        ),
        part(
            OutcomePart::PullRequestFixes,
            &[
                // Its task started after `a2` and before `n1`, whenever the pull request opened.
                json!({ "_id": "r1", "createdAt": at(2, 5), "productionStatus": "Verified",
                    "aiRunId": "run" }),
                json!({ "_id": "r2", "createdAt": at(2, 6), "productionStatus": "Regressed" }),
            ],
        ),
    ]));
    let of = |model: &str, value: u64, total: u64| json!({ "modelName": model, "value": value, "total": total });
    assert_eq!(
        answer["models"],
        json!({
            "rootCauses": [of("model-a", 1, 2), of("model-b", 2, 2), of("", 3, 3)],
            "fixes": [of("model-a", 2, 2), of("model-b", 0, 1)],
            "changes": [{ "weekStart": "2026-04-07", "modelName": "model-b" }],
        })
    );
}

#[test]
fn a_number_opens_the_records_it_counts_the_newest_first() {
    let incident = Subject {
        kind: SubjectKind::Incident,
        id: "inc-1".to_string(),
        title: Some("Checkout is down".to_string()),
        number: Some(7),
        number_with_prefix: Some("INC-7".to_string()),
        monitor_ids: Vec::new(),
        service_ids: Vec::new(),
        series_labels: None,
        created_at: None,
    };
    let investigation = |id: &str, made: String| {
        json!({
            "_id": id, "createdAt": made, "triggeredByIncidentId": "inc-1",
            "humanVerdict": "Confirmed", "autoGrade": "Partial", "analysisTldr": " A full disk. ",
        })
    };
    let pull_request = json!({
        "_id": "r1", "createdAt": at(1, 1), "productionStatus": "Regressed",
        "pullRequestNumber": 102, "title": "x".repeat(301), "pullRequestUrl": "javascript:void(0)",
    });
    let rows = OutcomeRows {
        parts: vec![
            part(
                OutcomePart::RootCauses,
                &[
                    investigation("b", at(1, 0)),
                    investigation("c", at(2, 0)),
                    investigation("a", at(1, 0)),
                ],
            ),
            part(OutcomePart::PullRequestFixes, &[pull_request]),
        ],
        subjects: HashMap::from([(
            (SubjectKind::Incident, "inc-1".to_string()),
            incident.link(),
        )]),
        is_partial: false,
    };
    let ids = |page| {
        let (total, records) = rows
            .records(OutcomePart::RootCauses, "confirmed", now(), page)
            .unwrap_or_default();
        let ids = records.iter().map(|record| record["id"].clone());
        (total, ids.collect::<Vec<Value>>())
    };
    assert_eq!(ids(0..2), (3, vec![json!("c"), json!("a")]));
    assert_eq!(ids(2..4), (3, vec![json!("b")]));
    assert_eq!(ids(3..5), (3, Vec::new()));

    let one = |part, outcome| {
        let found = rows.records(part, outcome, now(), 0..1);
        found.map(|(total, records)| (total, json!(records)))
    };
    assert_eq!(
        one(OutcomePart::RootCauses, "confirmed"),
        Some((
            3,
            json!([{
                "id": "c", "at": at(2, 0), "summary": "A full disk.",
                "humanVerdict": "Confirmed", "autoGrade": "Partial",
                "subject": {
                    "kind": "incident", "id": "inc-1", "title": "Checkout is down", "number": 7,
                    "numberWithPrefix": "INC-7",
                },
            }])
        ))
    );
    assert_eq!(
        one(OutcomePart::PullRequestFixes, "regressed"),
        Some((
            1,
            json!([{
                "id": "r1", "at": at(1, 1), "pullRequestNumber": 102,
                "pullRequestTitle": format!("{}…", "x".repeat(299)),
            }])
        ))
    );
    assert_eq!(one(OutcomePart::RootCauses, "wrong"), Some((0, json!([]))));
    assert_eq!(one(OutcomePart::Pages, "resolvedByAi"), None);
}
