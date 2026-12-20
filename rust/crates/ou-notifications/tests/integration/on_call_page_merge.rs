//! One page for somebody two pages reach about one record: which runs' pages merge,
//! which pages cover them, and where a merged page stands (Node's
//! `Common/Types/OnCallDutyPolicy/OnCallPageMerge.ts` and
//! `Common/Server/Utils/OnCall/OnCallPageMerge.ts`).

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_notifications::rules::{
    evaluate_merged_page_standing, find_cover_page, get_on_call_page_cover_name,
    get_on_call_page_merge_taken_over_message, get_on_call_page_merged_line,
    is_on_call_page_a_cover, is_on_call_page_mergeable, take_over_merged_page,
    OnCallMergedPageStanding, OnCallPageCoverKind, OnCallPageCoverName, OnCallRuleClaimStore,
    OnCallRunDescriptor, PolicyRunStatus, UserNotificationEventType, UserOnCallPageRecord,
    UserOnCallPageStatus,
};
use std::collections::HashMap;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const RECORD: &str = "incident:42";

fn t0() -> Result<DateTime<Utc>, chrono::ParseError> {
    "2026-06-01T10:00:00Z".parse()
}

/// A run of the policy "Payments" that OneUptime started for the record.
fn policy_run(execution_log_id: &str) -> OnCallRunDescriptor {
    OnCallRunDescriptor {
        execution_log_id: execution_log_id.to_owned(),
        policy_id: Some("policy-payments".to_owned()),
        policy_name: Some("Payments".to_owned()),
        page_again_number: 0,
        triggered_by_user_id: None,
        triggered_by_user_name: None,
        triggered_by_workflow_id: None,
        triggered_by_workflow_name: None,
        is_observer_page: false,
        event_type: UserNotificationEventType::IncidentCreated,
    }
}

/// A page Jane Doe sent from Slack or Microsoft Teams, with no policy behind it.
fn person_page_run(execution_log_id: &str) -> OnCallRunDescriptor {
    OnCallRunDescriptor {
        policy_id: None,
        policy_name: None,
        triggered_by_user_id: Some("user-jane".to_owned()),
        triggered_by_user_name: Some(" Jane Doe ".to_owned()),
        ..policy_run(execution_log_id)
    }
}

/// A workflow's direct page (its Page Users step), which records who ran the workflow.
fn workflow_page_run(execution_log_id: &str) -> OnCallRunDescriptor {
    OnCallRunDescriptor {
        policy_id: None,
        policy_name: None,
        triggered_by_user_id: Some("user-jane".to_owned()),
        triggered_by_user_name: Some("Jane Doe".to_owned()),
        triggered_by_workflow_id: Some("workflow-1".to_owned()),
        triggered_by_workflow_name: Some("Nightly Checks".to_owned()),
        ..policy_run(execution_log_id)
    }
}

/// `user-1`'s open page of `run` about the record, which sent `rule-a`.
fn page(log_id: &str, run: OnCallRunDescriptor, created_at: DateTime<Utc>) -> UserOnCallPageRecord {
    UserOnCallPageRecord {
        user_on_call_log_id: log_id.to_owned(),
        user_id: "user-1".to_owned(),
        record_key: RECORD.to_owned(),
        status: UserOnCallPageStatus::Executing,
        run_status: PolicyRunStatus::Executing,
        created_at,
        acknowledged_at: None,
        run,
        executed_claims: HashMap::from([("rule-a".to_owned(), 1_780_000_000_000)]),
    }
}

#[test]
fn a_policy_run_oneuptime_started_is_merged_and_covers() {
    let run = policy_run("run-a");
    assert!(!run.is_direct_page());
    assert!(!run.is_started_by_hand());
    assert!(is_on_call_page_mergeable(&run));
    assert!(is_on_call_page_a_cover(&run));
    assert_eq!(
        get_on_call_page_cover_name(&run),
        OnCallPageCoverName {
            kind: OnCallPageCoverKind::Policy,
            name: Some("Payments".to_owned()),
        }
    );
}

#[test]
fn a_policy_a_person_started_by_hand_is_never_merged() {
    let run = OnCallRunDescriptor {
        triggered_by_user_id: Some("user-jane".to_owned()),
        ..policy_run("run-a")
    };
    assert!(run.is_started_by_hand());
    assert!(run.is_ended_only_by_answer());
    assert!(!is_on_call_page_mergeable(&run));
    assert!(is_on_call_page_a_cover(&run));
}

#[test]
fn a_policy_a_workflow_started_is_merged_like_one_oneuptime_started() {
    // The run records who ran the workflow as well: still no policy started by hand.
    let run = OnCallRunDescriptor {
        triggered_by_user_id: Some("user-jane".to_owned()),
        triggered_by_workflow_id: Some("workflow-1".to_owned()),
        ..policy_run("run-a")
    };
    assert!(!run.is_started_by_hand());
    assert!(!run.is_ended_only_by_answer());
    assert!(is_on_call_page_mergeable(&run));
}

#[test]
fn a_page_a_person_sent_from_a_chat_is_never_merged() {
    let run = person_page_run("run-p");
    assert!(run.is_direct_page());
    assert!(run.is_person_page());
    assert!(!run.is_started_by_hand());
    assert!(!is_on_call_page_mergeable(&run));
    assert!(is_on_call_page_a_cover(&run));
    assert_eq!(
        get_on_call_page_cover_name(&run),
        OnCallPageCoverName {
            kind: OnCallPageCoverKind::PersonPage,
            name: Some("Jane Doe".to_owned()),
        }
    );
}

#[test]
fn a_workflows_direct_page_is_the_workflows_though_it_records_who_ran_it() {
    let run = workflow_page_run("run-w");
    assert!(run.is_direct_page());
    assert!(!run.is_person_page());
    assert!(is_on_call_page_mergeable(&run));
    let cover = get_on_call_page_cover_name(&run);
    assert_eq!(
        cover,
        OnCallPageCoverName {
            kind: OnCallPageCoverKind::WorkflowPage,
            name: Some("Nightly Checks".to_owned()),
        }
    );
    assert_eq!(
        get_on_call_page_merged_line(&cover),
        "Already paged about this through the workflow Nightly Checks, so not paged again."
    );
}

#[test]
fn a_page_again_pages_again_on_purpose() {
    let run = OnCallRunDescriptor {
        page_again_number: 2,
        triggered_by_user_id: Some("user-jane".to_owned()),
        ..policy_run("run-a")
    };
    // A page again a person asked for is a page again, not a policy started by hand.
    assert!(!run.is_started_by_hand());
    assert!(run.is_ended_only_by_answer());
    assert!(!is_on_call_page_mergeable(&run));
    assert!(is_on_call_page_a_cover(&run));
}

#[test]
fn an_observers_page_is_neither_merged_nor_a_cover() {
    let run = OnCallRunDescriptor {
        is_observer_page: true,
        triggered_by_user_id: Some("user-jane".to_owned()),
        ..policy_run("run-o")
    };
    assert!(!run.is_started_by_hand());
    assert!(!is_on_call_page_mergeable(&run));
    assert!(!is_on_call_page_a_cover(&run));
}

#[test]
fn a_test_page_is_neither_merged_nor_a_cover() {
    let run = OnCallRunDescriptor {
        event_type: UserNotificationEventType::Test,
        triggered_by_user_id: Some("user-jane".to_owned()),
        ..policy_run("run-t")
    };
    assert!(run.is_test_page());
    assert!(!run.is_started_by_hand());
    assert!(!is_on_call_page_mergeable(&run));
    assert!(!is_on_call_page_a_cover(&run));
}

#[test]
fn a_blank_name_names_nothing() {
    let run = OnCallRunDescriptor {
        policy_name: Some("   ".to_owned()),
        ..policy_run("run-a")
    };
    assert_eq!(get_on_call_page_cover_name(&run).name, None);
}

#[test]
fn a_merged_line_without_a_name_names_another_on_call_policy() {
    for kind in [
        OnCallPageCoverKind::Policy,
        OnCallPageCoverKind::PersonPage,
        OnCallPageCoverKind::WorkflowPage,
    ] {
        assert_eq!(
            get_on_call_page_merged_line(&OnCallPageCoverName {
                kind,
                name: Some("  ".to_owned()),
            }),
            "Already paged about this by another on-call policy, so not paged again."
        );
    }
    assert_eq!(
        get_on_call_page_merged_line(&OnCallPageCoverName {
            kind: OnCallPageCoverKind::Policy,
            name: Some(" Payments ".to_owned()),
        }),
        "Already paged about this by Payments, so not paged again."
    );
}

#[test]
fn a_take_over_line_names_the_page_that_is_over() {
    assert_eq!(
        get_on_call_page_merge_taken_over_message(Some(" Jane Doe "), true),
        "Their page from Jane Doe is over, so they are paged directly now."
    );
    assert_eq!(
        get_on_call_page_merge_taken_over_message(Some(""), false),
        "Their page from another on-call policy is over, so this policy pages them now."
    );
}

#[test]
fn a_page_that_is_never_merged_finds_no_cover() -> TestResult {
    let open = page("log-a", policy_run("run-a"), t0()?);
    assert_eq!(
        find_cover_page(&person_page_run("run-p"), "user-1", RECORD, &[open]),
        None
    );
    Ok(())
}

#[test]
fn the_persons_first_open_page_is_the_cover() -> TestResult {
    let t0 = t0()?;
    let later = page(
        "log-b",
        OnCallRunDescriptor {
            policy_name: Some("Platform".to_owned()),
            ..policy_run("run-b")
        },
        t0 + ChronoDuration::minutes(5),
    );
    let first = page("log-c", policy_run("run-c"), t0);
    let cover = find_cover_page(&policy_run("run-new"), "user-1", RECORD, &[later, first])
        .ok_or("expected a cover")?;
    assert_eq!(cover.user_on_call_log_id, "log-c");
    assert_eq!(cover.execution_log_id, "run-c");
    assert_eq!(
        cover.message,
        "Already paged about this by Payments, so not paged again."
    );
    Ok(())
}

#[test]
fn a_page_that_sent_everything_covers_while_its_run_still_pages() -> TestResult {
    let mut done = page("log-a", policy_run("run-a"), t0()?);
    done.status = UserOnCallPageStatus::Completed;
    let incoming = policy_run("run-new");
    assert!(find_cover_page(&incoming, "user-1", RECORD, std::slice::from_ref(&done)).is_some());

    done.run_status = PolicyRunStatus::Completed;
    assert_eq!(find_cover_page(&incoming, "user-1", RECORD, &[done]), None);
    Ok(())
}

#[test]
fn only_another_runs_page_about_the_same_record_and_kind_covers() -> TestResult {
    let t0 = t0()?;
    let incoming = policy_run("run-new");

    // The person's id is compared as Node compares it, lower-cased.
    let open = page("log-a", policy_run("run-a"), t0);
    assert!(find_cover_page(&incoming, "USER-1", RECORD, std::slice::from_ref(&open)).is_some());

    // This run's own page, whatever the case of its id.
    let own = page("log-own", policy_run("RUN-NEW"), t0);
    assert_eq!(find_cover_page(&incoming, "user-1", RECORD, &[own]), None);

    let other_record = UserOnCallPageRecord {
        record_key: "incident:43".to_owned(),
        ..open.clone()
    };
    assert_eq!(
        find_cover_page(&incoming, "user-1", RECORD, &[other_record]),
        None
    );

    let other_kind = UserOnCallPageRecord {
        run: OnCallRunDescriptor {
            event_type: UserNotificationEventType::AlertCreated,
            ..policy_run("run-a")
        },
        ..open.clone()
    };
    assert_eq!(
        find_cover_page(&incoming, "user-1", RECORD, &[other_kind]),
        None
    );

    assert_eq!(find_cover_page(&incoming, "user-2", RECORD, &[open]), None);
    Ok(())
}

#[test]
fn answered_escalated_failed_and_merged_pages_cover_nothing() -> TestResult {
    let t0 = t0()?;
    let incoming = policy_run("run-new");
    let open = page("log-a", policy_run("run-a"), t0);

    let answered = UserOnCallPageRecord {
        acknowledged_at: Some(t0),
        ..open.clone()
    };
    assert_eq!(
        find_cover_page(&incoming, "user-1", RECORD, &[answered]),
        None
    );
    for status in [
        UserOnCallPageStatus::Acknowledged,
        UserOnCallPageStatus::Escalated,
        UserOnCallPageStatus::Error,
        UserOnCallPageStatus::AlreadyPaged,
    ] {
        let closed = UserOnCallPageRecord {
            status,
            ..open.clone()
        };
        assert_eq!(
            find_cover_page(&incoming, "user-1", RECORD, &[closed]),
            None,
            "{status:?}"
        );
    }
    Ok(())
}

#[test]
fn a_direct_page_that_names_nobody_covers_nothing() -> TestResult {
    let t0 = t0()?;
    let unnamed_workflow = page(
        "log-w",
        OnCallRunDescriptor {
            triggered_by_workflow_name: None,
            ..workflow_page_run("run-w")
        },
        t0,
    );
    let unnamed_person = page(
        "log-p",
        OnCallRunDescriptor {
            triggered_by_user_name: Some(" ".to_owned()),
            ..person_page_run("run-p")
        },
        t0,
    );
    assert_eq!(
        find_cover_page(
            &policy_run("run-new"),
            "user-1",
            RECORD,
            &[unnamed_workflow, unnamed_person]
        ),
        None
    );
    Ok(())
}

#[test]
fn a_merged_page_whose_cover_is_gone_takes_the_page_over() {
    let reading = evaluate_merged_page_standing(None, true);
    assert_eq!(reading.standing, OnCallMergedPageStanding::TakesOver);
    assert!(reading.claims_to_import.is_empty());
    assert_eq!(
        reading.take_over_message.as_deref(),
        Some("Their page from another on-call policy is over, so they are paged directly now.")
    );
}

#[test]
fn a_merged_page_is_answered_with_its_cover() -> TestResult {
    let t0 = t0()?;
    let answered = UserOnCallPageRecord {
        acknowledged_at: Some(t0 + ChronoDuration::minutes(3)),
        status: UserOnCallPageStatus::Acknowledged,
        ..page("log-a", policy_run("run-a"), t0)
    };
    let reading = evaluate_merged_page_standing(Some(&answered), false);
    assert_eq!(reading.standing, OnCallMergedPageStanding::Answered);
    assert_eq!(
        reading.acknowledged_at,
        Some(t0 + ChronoDuration::minutes(3))
    );
    assert!(reading.claims_to_import.is_empty());
    assert_eq!(reading.take_over_message, None);

    // Marked acknowledged without its moment: answered all the same, never paged again.
    let marked = UserOnCallPageRecord {
        acknowledged_at: None,
        ..answered
    };
    let reading = evaluate_merged_page_standing(Some(&marked), false);
    assert_eq!(reading.standing, OnCallMergedPageStanding::Answered);
    assert_eq!(reading.acknowledged_at, None);
    Ok(())
}

#[test]
fn a_merged_page_waits_while_its_cover_is_open() -> TestResult {
    let mut cover = page("log-a", policy_run("run-a"), t0()?);
    assert_eq!(
        evaluate_merged_page_standing(Some(&cover), false).standing,
        OnCallMergedPageStanding::Waits
    );
    // All of its notifications sent, while its run still pages.
    cover.status = UserOnCallPageStatus::Completed;
    let reading = evaluate_merged_page_standing(Some(&cover), false);
    assert_eq!(reading.standing, OnCallMergedPageStanding::Waits);
    assert!(reading.claims_to_import.is_empty());
    assert_eq!(reading.take_over_message, None);
    Ok(())
}

#[test]
fn a_merged_page_takes_over_counting_what_its_cover_sent() -> TestResult {
    let escalated = UserOnCallPageRecord {
        status: UserOnCallPageStatus::Escalated,
        run_status: PolicyRunStatus::Completed,
        ..page("log-a", policy_run("run-a"), t0()?)
    };
    let reading = evaluate_merged_page_standing(Some(&escalated), false);
    assert_eq!(reading.standing, OnCallMergedPageStanding::TakesOver);
    assert_eq!(reading.claims_to_import, escalated.executed_claims);
    assert_eq!(
        reading.take_over_message.as_deref(),
        Some("Their page from Payments is over, so this policy pages them now.")
    );
    Ok(())
}

#[test]
fn a_cover_whose_run_failed_after_it_sent_still_counts_as_sent() -> TestResult {
    // The person's page sent its notifications; its run failed later, at another level.
    let sent = UserOnCallPageRecord {
        status: UserOnCallPageStatus::Completed,
        run_status: PolicyRunStatus::Error,
        ..page("log-a", policy_run("run-a"), t0()?)
    };
    let reading = evaluate_merged_page_standing(Some(&sent), false);
    assert_eq!(reading.standing, OnCallMergedPageStanding::TakesOver);
    assert_eq!(reading.claims_to_import, sent.executed_claims);
    Ok(())
}

#[test]
fn a_cover_that_failed_counts_nothing_as_sent() -> TestResult {
    let failed = UserOnCallPageRecord {
        status: UserOnCallPageStatus::Error,
        run_status: PolicyRunStatus::Executing,
        ..page("log-a", policy_run("run-a"), t0()?)
    };
    let reading = evaluate_merged_page_standing(Some(&failed), false);
    assert_eq!(reading.standing, OnCallMergedPageStanding::TakesOver);
    assert!(reading.claims_to_import.is_empty());
    Ok(())
}

#[test]
fn a_page_merged_into_another_is_no_open_cover() -> TestResult {
    // Open is sending, or all sent while the run pages: never a merged page itself.
    let merged = UserOnCallPageRecord {
        status: UserOnCallPageStatus::AlreadyPaged,
        run_status: PolicyRunStatus::Executing,
        ..page("log-a", policy_run("run-a"), t0()?)
    };
    assert_eq!(
        evaluate_merged_page_standing(Some(&merged), false).standing,
        OnCallMergedPageStanding::TakesOver
    );
    Ok(())
}

#[test]
fn only_a_page_that_takes_over_imports_its_covers_claims() -> TestResult {
    let t0 = t0()?;
    let store = OnCallRuleClaimStore::new(None);
    assert!(store.try_claim("log-merged", "rule-b", t0));

    let open = page("log-a", policy_run("run-a"), t0);
    let waiting = evaluate_merged_page_standing(Some(&open), false);
    assert!(!take_over_merged_page(&store, "log-merged", &waiting));
    assert_eq!(store.claims_map("log-merged").len(), 1);

    let over = UserOnCallPageRecord {
        status: UserOnCallPageStatus::Escalated,
        run_status: PolicyRunStatus::Completed,
        executed_claims: HashMap::from([("rule-a".to_owned(), 1), ("rule-b".to_owned(), 2)]),
        ..open
    };
    let taking_over = evaluate_merged_page_standing(Some(&over), false);
    assert!(take_over_merged_page(&store, "log-merged", &taking_over));
    assert_eq!(
        store.claims_map("log-merged"),
        HashMap::from([
            ("rule-a".to_owned(), 1),
            ("rule-b".to_owned(), t0.timestamp_millis()),
        ])
    );
    Ok(())
}

#[test]
fn passed_on_and_already_paged_serialize_as_node_strings_and_passed_on_cover_transfers_claims(
) -> TestResult {
    assert_eq!(
        serde_json::to_string(&UserOnCallPageStatus::PassedOn)?,
        r#""Passed On""#
    );
    assert_eq!(
        serde_json::to_string(&UserOnCallPageStatus::AlreadyPaged)?,
        r#""Already Paged""#
    );
    assert_eq!(UserOnCallPageStatus::PassedOn.as_str(), "Passed On");
    assert_eq!(UserOnCallPageStatus::AlreadyPaged.as_str(), "Already Paged");

    let mut cover = page("cover-passed-on", policy_run("run-a"), t0()?);
    cover.status = UserOnCallPageStatus::PassedOn;
    let reading = evaluate_merged_page_standing(Some(&cover), false);
    assert_eq!(reading.standing, OnCallMergedPageStanding::TakesOver);
    assert!(reading.claims_to_import.contains_key("rule-a"));
    Ok(())
}
