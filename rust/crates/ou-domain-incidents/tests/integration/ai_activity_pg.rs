//! AI Activity and AI Insights of a project's incidents and alerts, asked over HTTP on PostgreSQL:
//! what OneUptime AI did about them, as far as it got, and nothing about an incident that its
//! reader may not see.

use crate::ai_outcomes_pg::{ago, ids_of, world_with, TestResult, World};
use crate::on_call_world::run_sql;
use axum::http::{HeaderMap, StatusCode};
use chrono::{Duration, SecondsFormat};
use ou_db_pg::{PgHookRegistry, UserPermission};
use serde_json::{json, Value};
use uuid::Uuid;

const LOGS: &str = "/ai-activity/incident/logs";
const INSIGHTS: &str = "/ai-activity/incident/insights";

/// The report of an investigation that got no short summary of its own.
const REPORT: &str = "**Summary**
Checkout runs out of memory at 512Mi [C1].

**Suggested next steps**
1. Raise the memory limit of checkout to 1Gi [C1].
2. Watch its heap for a day.";
const SUMMARY: &str = "Checkout runs out of memory at 512Mi.";
const FIRST_STEP: &str = "Raise the memory limit of checkout to 1Gi.";

/// The moment so many minutes ago, as an answer says it.
fn at(minutes: i64) -> String {
    ago(Duration::minutes(minutes)).to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `row` with what `more` says.
fn with(mut row: Value, more: Value) -> Value {
    if let (Value::Object(row), Value::Object(more)) = (&mut row, more) {
        row.extend(more);
    }
    row
}

/// An investigation of `incident` that completed, or how `more` says it went, so many minutes ago.
async fn investigation(w: &World, incident: Uuid, minutes: i64, more: Value) -> TestResult<Uuid> {
    let run = json!({
        "runType": "Investigation",
        "status": "Completed",
        "triggeredByIncidentId": incident,
        "createdAt": at(minutes),
    });
    w.keep("AIRun", with(run, more)).await
}

/// The report of the investigation `run`, posted to `incident`.
async fn report(w: &World, run: Uuid, incident: Uuid) -> TestResult {
    let item = json!({
        "incidentId": incident,
        "aiRunId": run,
        "incidentFeedEventType": "RootCause",
        "feedInfoInMarkdown": REPORT,
        "displayColor": "#3b82f6",
    });
    w.keep("IncidentFeed", item).await?;
    Ok(())
}

/// Investigations of `incident`, one a minute from so many minutes ago to so many.
async fn many(w: &World, incident: Uuid, (from, to): (i64, i64)) -> TestResult {
    let (project, now) = (w.project, at(0));
    let sql = format!(
        r#"INSERT INTO "AIRun" ("version", "projectId", "runType", "status",
               "triggeredByIncidentId", "createdAt")
           SELECT 1, '{project}', 'Investigation', 'Completed', '{incident}',
               '{now}'::timestamptz - make_interval(mins => minutes)
           FROM generate_series({from}, {to}) AS minutes;"#
    );
    run_sql(&w.pool, sql).await
}

async fn page(w: &World, path: &str, reader: &HeaderMap, ask: Value) -> TestResult<Value> {
    let (status, body) = w.post(path, reader, ask).await?;
    assert_eq!(status, StatusCode::OK, "{path}: {body}");
    Ok(body)
}

/// A member of the project for what has the label `label`.
async fn member_for(w: &World, label: Uuid) -> TestResult<HeaderMap> {
    let member = UserPermission::allow("ProjectMember").with_labels([label.to_string()]);
    w.person(vec![member]).await
}

/// An investigation says what it found, what became of that, and which incident it is about.
/// Once it completed without a short summary, it says the one its report opens with. A report
/// posted to another incident is not its own.
#[tokio::test]
async fn an_investigation_says_what_it_found() -> TestResult {
    let (_database, w) = ou_testkit::or_skip!(world_with(PgHookRegistry::new()).await?);
    let checkout = w.incident("Checkout is down", None).await?;
    let search = w.incident("Search is slow", None).await?;
    let long = "The pool ran dry. ".repeat(25);
    let judged = json!({
        "completedAt": at(8),
        "analysisTldr": long,
        "humanVerdict": "Confirmed",
        "autoGrade": "Match",
    });
    let judged = investigation(&w, checkout, 10, judged).await?;
    let reported = investigation(&w, checkout, 20, json!({})).await?;
    let running = json!({ "status": "Running" });
    let running = investigation(&w, checkout, 30, running).await?;
    let silent = investigation(&w, search, 40, json!({})).await?;
    for run in [reported, running, silent] {
        report(&w, run, checkout).await?;
    }

    let owner = w.owner().await?;
    let told = page(&w, LOGS, &owner, json!({})).await?;
    let about = json!({ "kind": "incident", "id": checkout, "title": "Checkout is down" });
    let entry = |run: Uuid, minutes: i64, more: Value| {
        let entry = json!({
            "kind": "Investigation",
            "id": run,
            "at": at(minutes),
            "subject": about,
            "status": "Completed",
        });
        with(entry, more)
    };
    let of_search = json!({ "kind": "incident", "id": search, "title": "Search is slow" });
    assert_eq!(
        told,
        json!({
            "subjectKind": "incident",
            "entries": [
                entry(judged, 10, json!({
                    "completedAt": at(8),
                    "summary": format!("{}\u{2026}", &long[..299]),
                    "humanVerdict": "Confirmed",
                    "autoGrade": "Match",
                })),
                entry(reported, 20, json!({ "reportSummary": SUMMARY })),
                entry(running, 30, json!({ "status": "Running" })),
                entry(silent, 40, json!({ "subject": of_search })),
            ],
            "nextBefore": null,
            "hiddenKinds": [],
        })
    );
    Ok(())
}

/// A fix says what it is, why, and how it ended, and never its plan. A fix pull request is one
/// entry, which stands where its newest turn does, with what production shows since it merged.
#[tokio::test]
async fn a_fix_says_how_it_ended_and_a_pull_request_where_it_stands() -> TestResult {
    let (_database, w) = ou_testkit::or_skip!(world_with(PgHookRegistry::new()).await?);
    let checkout = w.incident("Checkout is down", None).await?;
    let fix = json!({
        "incidentId": checkout,
        "status": "AutoExecuted",
        "executionMode": "Automatic",
        "suggestionType": "Command",
        "rationaleMarkdown": "A worker is stuck",
        "commandPlan": { "steps": ["restart worker-7"] },
        "verificationStatus": "Verified",
        "ruleNameSnapshot": "Restart stuck workers",
        "createdAt": at(10),
    });
    let fix = w.keep("AutoRemediationSuggestion", fix).await?;
    let turn = |minutes: i64, more: Value| {
        let turn = json!({ "runType": "CodeFix", "createdAt": at(minutes) });
        with(turn, more)
    };
    let first = json!({
        "status": "Completed",
        "completedAt": at(25),
        "taskNumber": 12,
        "codeFixTaskType": "FixException",
        "triggeredByIncidentId": checkout,
    });
    let task = w.keep("AIRun", turn(30, first)).await?;
    let pull_request = json!({
        "aiRunId": task,
        "title": "Handle a null cart",
        "productionStatus": "Watching",
        "productionCheck": "Recurrence",
        "productionSummary": "Not seen since the deploy",
        "deployedAt": at(15),
        "deployedVersion": "2.4.1",
        "deployedCommitSha": "abc123",
        "createdAt": at(26),
    });
    w.keep("AIAgentTaskPullRequest", pull_request).await?;
    let reply = json!({ "status": "Running", "codeTaskId": task });
    w.keep("AIRun", turn(5, reply)).await?;

    let owner = w.owner().await?;
    let told = page(&w, LOGS, &owner, json!({})).await?;
    let about = json!({ "kind": "incident", "id": checkout, "title": "Checkout is down" });
    assert_eq!(
        told["entries"],
        json!([
            {
                "kind": "Fix",
                "id": fix,
                "at": at(10),
                "subject": about,
                "status": "AutoExecuted",
                "suggestionType": "Command",
                "executionMode": "Automatic",
                "rationale": "A worker is stuck",
                "verificationStatus": "Verified",
                "ruleName": "Restart stuck workers",
            },
            {
                "kind": "FixTask",
                "id": task,
                "at": at(30),
                "subject": about,
                "status": "Running",
                "taskNumber": 12,
                "codeFixTaskType": "FixException",
                "production": {
                    "status": "Watching",
                    "check": "Recurrence",
                    "summary": "Not seen since the deploy",
                    "deployedAt": at(15),
                    "deployedVersion": "2.4.1",
                    "deployedCommitSha": "abc123",
                },
            },
        ])
    );
    let insights = page(&w, INSIGHTS, &owner, json!({})).await?;
    let outcomes = &insights["fixTaskOutcomes"];
    assert_eq!(outcomes["total"], 1, "{insights}");
    assert_eq!(outcomes["inProgress"], 1, "{insights}");
    assert_eq!(outcomes["pullRequestsOpened"], 0, "{insights}");

    // Whoever may not read fixes is told that they are hidden, not that there are none.
    let viewer = vec![UserPermission::allow("IncidentViewer")];
    let viewer = w.person(viewer).await?;
    let told = page(&w, LOGS, &viewer, json!({})).await?;
    assert_eq!(ids_of(&told["entries"]), [task.to_string()], "{told}");
    assert_eq!(told["hiddenKinds"], json!(["Fix", "Command"]), "{told}");
    let insights = page(&w, INSIGHTS, &viewer, json!({})).await?;
    assert_eq!(insights["fixesHidden"], true, "{insights}");
    assert_eq!(insights["totals"]["fixes"], 0, "{insights}");
    assert_eq!(insights["totals"]["fixTasks"], 1, "{insights}");
    Ok(())
}

/// A page reads on when what it read is about incidents its reader may not see, and says where
/// the next one begins when it has read enough.
#[tokio::test]
async fn activity_reads_on_past_the_incidents_its_reader_may_not_see() -> TestResult {
    let (_database, w) = ou_testkit::or_skip!(world_with(PgHookRegistry::new()).await?);
    let shop = w.label("Shop").await?;
    let checkout = w.incident("Checkout is down", Some(shop)).await?;
    let payroll = w.incident("Salaries are late", None).await?;
    let theirs = investigation(&w, checkout, 1000, json!({})).await?;
    let reader = member_for(&w, shop).await?;

    many(&w, payroll, (1, 150)).await?;
    let told = page(&w, LOGS, &reader, json!({})).await?;
    assert_eq!(ids_of(&told["entries"]), [theirs.to_string()], "{told}");
    assert_eq!(told["nextBefore"], Value::Null, "{told}");

    many(&w, payroll, (151, 400)).await?;
    let told = page(&w, LOGS, &reader, json!({})).await?;
    assert_eq!(told["entries"], json!([]), "{told}");
    let next = json!({ "before": told["nextBefore"].as_str().ok_or("no next page")? });
    let told = page(&w, LOGS, &reader, next).await?;
    assert_eq!(ids_of(&told["entries"]), [theirs.to_string()], "{told}");
    assert_eq!(told["nextBefore"], Value::Null, "{told}");
    Ok(())
}

/// Insights count every incident of the window that their reader may see, investigated or not,
/// and nothing of another: neither its investigation and fix, nor the command that failed there,
/// nor why one was not investigated. A problem says what was found last and what to do next.
#[tokio::test]
async fn insights_are_about_the_incidents_that_their_reader_may_see() -> TestResult {
    let (_database, w) = ou_testkit::or_skip!(world_with(PgHookRegistry::new()).await?);
    let shop = w.label("Shop").await?;
    let mut raised = Vec::new();
    for _ in 0..3 {
        raised.push(w.incident("Checkout is down", Some(shop)).await?);
    }
    let payroll = w.incident("Salaries are late", None).await?;
    w.incident("The vault is open", None).await?;
    for (incident, minutes) in [(raised[0], 60), (payroll, 50)] {
        let run = investigation(&w, incident, minutes, json!({})).await?;
        report(&w, run, incident).await?;
        let command = json!({
            "aiRunId": run,
            "origin": "AiInvestigation",
            "stepId": "command",
            "stepType": "Bash",
            "status": "Failed",
            "script": "kubectl get pods",
            "timeoutInMs": 30_000,
            "claimDeadlineAt": at(0),
        });
        w.keep("RunnerJob", command).await?;
        let fix = json!({
            "incidentId": incident,
            "status": "AutoExecuted",
            "executionMode": "Automatic",
            "createdAt": at(minutes),
        });
        w.keep("AutoRemediationSuggestion", fix).await?;
    }
    // Two of the shop and the vault were not investigated.
    let decided = format!(
        r#"UPDATE "Incident" SET "aiInvestigationDecision" = '{{"code":"provider_missing"}}'::jsonb
           WHERE "projectId" = '{}';"#,
        w.project
    );
    run_sql(&w.pool, decided).await?;

    let owner = w.owner().await?;
    let of_shop = member_for(&w, shop).await?;
    for (reader, incidents, problems) in [(&owner, 5, 2), (&of_shop, 3, 1)] {
        let told = page(&w, INSIGHTS, reader, json!({})).await?;
        let totals = &told["totals"];
        assert_eq!(totals["occurrences"], incidents, "{told}");
        for each in ["problems", "investigations", "fixes", "commands"] {
            assert_eq!(totals[each], problems, "{each}: {told}");
        }
        assert_eq!(totals["failedCommands"], problems, "{told}");
        assert_eq!(told["coverage"]["subjects"], incidents, "{told}");
        assert_eq!(told["coverage"]["investigatedSubjects"], problems, "{told}");
        assert_eq!(
            told["coverage"]["notInvestigated"],
            json!([{ "code": "provider_missing", "count": incidents - problems }]),
            "{told}"
        );
        assert_eq!(told["isPartial"], false, "{told}");
        let text = told.to_string();
        let is_told_of_payroll = text.contains("Salaries are late");
        assert_eq!(is_told_of_payroll, incidents == 5, "{text}");
        let names_payroll = text.contains(&payroll.to_string());
        assert_eq!(names_payroll, incidents == 5, "{text}");

        let checkout = &told["problems"][0];
        assert_eq!(checkout["title"], "Checkout is down", "{told}");
        assert_eq!(checkout["occurrenceCount"], 3, "{told}");
        assert_eq!(checkout["investigationCount"], 1, "{told}");
        assert_eq!(checkout["latestFinding"]["text"], SUMMARY, "{told}");
        assert_eq!(checkout["latestNextStep"], FIRST_STEP, "{told}");
    }
    Ok(())
}

/// Insights say how many of the fixes that wait for a second person their reader approved first,
/// and when the window held more than they read.
#[tokio::test]
async fn insights_say_what_waits_for_a_second_person_and_when_they_read_only_a_part() -> TestResult
{
    let (_database, w) = ou_testkit::or_skip!(world_with(PgHookRegistry::new()).await?);
    let checkout = w.incident("Checkout is down", None).await?;
    let [ada, bob] = [(); 2].map(|()| Uuid::new_v4());
    for first in [Some(ada), None] {
        let fix = json!({
            "incidentId": checkout,
            "status": "Suggested",
            "executionMode": "Suggest",
            "firstApprovedByUserId": first,
            "createdAt": at(10),
        });
        w.keep("AutoRemediationSuggestion", fix).await?;
    }
    for (person, approved_first) in [(ada, json!(1)), (bob, Value::Null)] {
        let member = vec![UserPermission::allow("ProjectMember")];
        let member = w.person_with_id(person, member).await?;
        let told = page(&w, INSIGHTS, &member, json!({})).await?;
        let insight = &told["insights"][0];
        assert_eq!(insight["kind"], "FixesAwaitingApproval", "{told}");
        assert_eq!(insight["count"], 2, "{told}");
        assert_eq!(insight["approvedFirstByReaderCount"], approved_first);
        assert_eq!(told["isPartial"], false, "{told}");
    }

    many(&w, checkout, (1, 1000)).await?;
    let owner = w.owner().await?;
    let told = page(&w, INSIGHTS, &owner, json!({})).await?;
    assert_eq!(told["totals"]["investigations"], 1000, "{told}");
    assert_eq!(told["isPartial"], true);
    Ok(())
}
