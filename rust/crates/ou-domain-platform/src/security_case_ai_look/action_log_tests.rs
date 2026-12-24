//! How a row of the log reads its engine's run (the table of Node's `SecurityCaseResponseLook`
//! tests): every way a run ends, and what stays without one.

use std::sync::Arc;

use ou_db_pg::{PgServiceConfig, RecordingAuditEmitter, RecordingWorkflowEmitter, SqlxPgExecutor};

use super::*;
use crate::security_case_ai_look::limits::ActionReason as Reason;
use crate::security_case_ai_look::limits::ActionStatus as Status;

fn at(text: &str) -> DateTime<Utc> {
    text.parse().unwrap_or_default()
}

fn now() -> DateTime<Utc> {
    at("2026-12-20T12:00:00Z")
}

/// A row about `kind` that stands as `status`, written a minute ago, with a run of the engine's.
fn row(kind: ActionKind, status: Status) -> ActionRow {
    let written = now() - Duration::minutes(1);
    ActionRow {
        id: Uuid::new_v4(),
        log: LogRow {
            kind,
            status,
            reason: if status == Status::Asked {
                Reason::SettingAsks
            } else {
                Reason::OnItsOwn
            },
            mode: None,
            step_key: Some("contain:block-ip:203.0.113.9".to_string()),
            created_at: written,
            done_at: None,
        },
        target: Some("203.0.113.9".to_string()),
        run_id: Some(Uuid::new_v4()),
        report: None,
        evidence: None,
        asked_at: (status == Status::Asked).then_some(written),
        changed_at: written,
    }
}

fn run(status: &str, result: Value) -> EngineRun {
    EngineRun {
        status: status.to_string(),
        result,
        error: None,
        completed_at: Some(at("2026-12-20T11:59:30Z")),
    }
}

/// What a person decided.
fn decided(decision: &str, by: Uuid) -> Value {
    json!({
        "status": "Succeeded",
        "approval": {
            "decision": decision,
            "decidedAt": "2026-12-20T11:59:00.000Z",
            "decidedByUserId": by,
        },
    })
}

/// A step that was skipped, for what it acts on is in `state`.
fn skipped(state: &str) -> Value {
    json!({ "status": "Skipped", "targets": [{ "value": "203.0.113.9", "state": state }] })
}

#[test]
fn what_the_engine_did_is_done_on_its_own_or_with_a_persons_word() {
    let doing = row(ActionKind::BlockAddress, Status::Doing);
    let done = run("Succeeded", json!({ "status": "Succeeded" }));
    assert_eq!(
        settled(&doing, Some(&done), now()),
        Some(Change {
            done_at: done.completed_at,
            ..Change::to(Status::Done, Reason::OnItsOwn)
        })
    );

    let asked = row(ActionKind::BlockAddress, Status::Asked);
    let ana = Uuid::new_v4();
    let approved = run("Succeeded", decided("Approved", ana));
    let change = Change {
        done_at: approved.completed_at,
        decided_at: Some(at("2026-12-20T11:59:00Z")),
        decided_by: Some(ana),
        ..Change::to(Status::Done, Reason::Approved)
    };
    assert_eq!(
        settled(&asked, Some(&approved), now()),
        Some(change.clone())
    );
    // One that waited for a person and runs now was asked for too.
    let approved_and_doing = ActionRow {
        asked_at: Some(now()),
        ..row(ActionKind::BlockAddress, Status::Doing)
    };
    let read = settled(&approved_and_doing, Some(&approved), now());
    assert_eq!(read, Some(change));
}

#[test]
fn a_step_the_engine_waits_with_for_a_person_is_asked() {
    let waiting = run("Waiting for Approval", json!({ "status": "Pending" }));
    let doing = row(ActionKind::ContainHost, Status::Doing);
    assert_eq!(
        settled(&doing, Some(&waiting), now()),
        Some(Change {
            asked_at: Some(now()),
            ..Change::to(Status::Asked, Reason::OnItsOwn)
        })
    );
    // Nothing is new while it waits on.
    let asked = row(ActionKind::ContainHost, Status::Asked);
    assert_eq!(settled(&asked, Some(&waiting), now()), None);
}

#[test]
fn a_step_the_engine_did_not_have_to_do_is_left_with_what_it_found() {
    for (kind, result, reason) in [
        (
            ActionKind::BlockAddress,
            skipped("Protected"),
            Reason::ProtectedTarget,
        ),
        (
            ActionKind::BlockAddress,
            skipped("Already Done"),
            Reason::AlreadyBlocked,
        ),
        (
            ActionKind::RequestCodeFix,
            json!({ "status": "Skipped" }),
            Reason::NothingToFixInCode,
        ),
    ] {
        let read = settled(
            &row(kind, Status::Doing),
            Some(&run("Succeeded", result)),
            now(),
        );
        assert_eq!(read, Some(Change::to(Status::Left, reason)), "{reason:?}");
    }
    // Any other step that had nothing to do is done: the case has that status already.
    let read = settled(
        &row(ActionKind::MarkContained, Status::Doing),
        Some(&run("Succeeded", json!({ "status": "Skipped" }))),
        now(),
    );
    assert_eq!(read.and_then(|change| change.status), Some(Status::Done));
}

#[test]
fn a_step_that_failed_keeps_what_the_engine_said() {
    let doing = row(ActionKind::ContainAccount, Status::Doing);
    let of_the_step = run(
        "Failed",
        json!({ "status": "Failed", "error": "The directory refused it." }),
    );
    let read = settled(&doing, Some(&of_the_step), now());
    assert_eq!(
        read,
        Some(Change {
            error: Some("The directory refused it.".to_string()),
            ..Change::to(Status::Failed, Reason::EngineFailed)
        })
    );
    let of_the_run = EngineRun {
        error: Some("The run was interrupted.".to_string()),
        ..of_the_step
    };
    let read = settled(&doing, Some(&of_the_run), now());
    let error = read.and_then(|change| change.error);
    assert_eq!(error.as_deref(), Some("The run was interrupted."));
}

#[test]
fn a_step_a_person_turned_down_is_declined() {
    let asked = row(ActionKind::BlockAddress, Status::Asked);
    let ben = Uuid::new_v4();
    let rejected = run("Cancelled", decided("Rejected", ben));
    assert_eq!(
        settled(&asked, Some(&rejected), now()),
        Some(Change {
            decided_at: Some(at("2026-12-20T11:59:00Z")),
            decided_by: Some(ben),
            ..Change::to(Status::Declined, Reason::DeclinedByPerson)
        })
    );
    // Its whole run was cancelled: nobody answered the question.
    let cancelled = run("Cancelled", json!({ "status": "Skipped" }));
    assert_eq!(
        settled(&asked, Some(&cancelled), now()),
        Some(Change {
            decided_at: cancelled.completed_at,
            ..Change::to(Status::Declined, Reason::DeclinedByPerson)
        })
    );
}

#[test]
fn a_step_a_person_took_back_is_undone() {
    let done = row(ActionKind::BlockAddress, Status::Done);
    let cleo = Uuid::new_v4();
    let undone = run(
        "Succeeded",
        json!({ "status": "Succeeded", "targets": [{
            "value": "203.0.113.9",
            "state": "Undone",
            "undoneAt": "2026-12-20T11:58:00.000Z",
            "undoneByUserId": cleo,
        }] }),
    );
    assert_eq!(
        settled(&done, Some(&undone), now()),
        Some(Change {
            undone_at: Some(at("2026-12-20T11:58:00Z")),
            undone_by: Some(cleo),
            ..Change::to(Status::Undone, Reason::UndoneByPerson)
        })
    );
    let stands = run("Succeeded", json!({ "status": "Succeeded" }));
    assert_eq!(settled(&done, Some(&stands), now()), None);
}

#[test]
fn a_step_nothing_carries_out_has_failed_after_ten_minutes() {
    let failed = Some(Change::to(Status::Failed, Reason::EngineFailed));
    for status in [Status::Doing, Status::Asked] {
        let fresh = row(ActionKind::BlockAddress, status);
        assert_eq!(settled(&fresh, None, now()), None, "{status:?}");
        let lost = ActionRow {
            changed_at: now() - Duration::minutes(11),
            ..fresh
        };
        assert_eq!(settled(&lost, None, now()), failed, "{status:?}");
    }
    // A person approved it after days: it is measured from there, not from when it was asked.
    let approved_late = ActionRow {
        asked_at: Some(now() - Duration::days(3)),
        ..row(ActionKind::MarkStepDone, Status::Doing)
    };
    assert_eq!(settled(&approved_late, None, now()), None);
    // What waits for an answer on the case's own card waits as long as it takes.
    let on_its_card = ActionRow {
        run_id: None,
        changed_at: now() - Duration::days(3),
        ..row(ActionKind::OfferRuleException, Status::Asked)
    };
    assert_eq!(settled(&on_its_card, None, now()), None);
    // What is over stays as it is.
    for status in [Status::Left, Status::Declined, Status::Failed] {
        let over = ActionRow {
            changed_at: now() - Duration::days(3),
            ..row(ActionKind::BlockAddress, status)
        };
        assert_eq!(settled(&over, None, now()), None, "{status:?}");
        let run = run("Succeeded", json!({ "status": "Succeeded" }));
        assert_eq!(settled(&over, Some(&run), now()), None, "{status:?}");
    }
}

/// The report of a close is kept as the case's closing note where nobody wrote one, and is told
/// once, as any other change of the note is: to workflows and to the audit log.
#[tokio::test]
async fn a_closing_report_is_told_as_any_change_of_the_closing_note(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let [project, status, priority, case] = [(); 4].map(|()| Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r##"INSERT INTO "Project" ("_id", "version", "name", "slug")
            VALUES ('{project}', 1, 'Shop', 'shop-{project}');
            INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "isClosedStatus", "order")
            VALUES ('{status}', 1, '{project}', 'Closed', 'closed', '#22c55e', TRUE, 1);
            INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "order")
            VALUES ('{priority}', 1, '{project}', 'Medium', 'medium', '#f59e0b', 1);
            INSERT INTO "SecurityCase" ("_id", "version", "projectId", "title", "caseNumberWithPrefix",
                "securityCaseStatusId", "securityCasePriorityId", "closedAt")
            VALUES ('{case}', 1, '{project}', 'Many failed sign-ins', 'SEC-7', '{status}', '{priority}', NOW())"##
    )))
    .execute(&pool)
    .await?;
    let workflows = Arc::new(RecordingWorkflowEmitter::default());
    let audit_log = Arc::new(RecordingAuditEmitter::default());
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            workflow_emitter: Some(workflows.clone()),
            audit_emitter: Some(audit_log.clone()),
            ..PgServiceConfig::default()
        },
    );
    let log = CaseLog {
        pool: &pool,
        service: &service,
        project_id: project,
        case_id: case,
        ai_name: "OneUptime AI",
        now: Utc::now(),
    };
    for report in ["The address is blocked.", "The address is blocked again."] {
        log.keep_closing_note(report).await?;
    }

    let kept = json!({ "closingNote": "The address is blocked." });
    let note: Value = sqlx::query_scalar(
        r#"SELECT jsonb_build_object('closingNote', "closingNote") FROM "SecurityCase" WHERE "_id" = $1"#,
    )
    .bind(case)
    .fetch_one(&pool)
    .await?;
    assert_eq!(note, kept);
    let started: Vec<(String, String, Value)> = (workflows.events().into_iter())
        .map(|event| (event.record_id, event.trigger, Value::Object(event.data)))
        .collect();
    assert_eq!(
        started,
        vec![(case.to_string(), "on-update".to_string(), kept.clone())]
    );
    let recorded: Vec<(String, String, Value)> = (audit_log.updates().into_iter())
        .map(|update| {
            let event = update.event;
            (
                event.record_id,
                event.actor_type,
                Value::Object(update.after),
            )
        })
        .collect();
    assert_eq!(
        recorded,
        vec![(case.to_string(), "System".to_string(), kept)]
    );
    Ok(())
}
