//! The SLA engine (src/sla.rs): IncidentSlaStartUtil (Utils/Incident/IncidentSlaStart.ts),
//! IncidentSlaDue (Server/Utils/Incident/IncidentSlaDue.ts) and the SLA moves of
//! IncidentSlaService.

use crate::common::{
    at, state, three_states, TestResult, PROJ, ST_ACK, ST_CLOSED, ST_CREATED, ST_RES,
};
use chrono::{DateTime, Duration, Utc};
use ou_domain_incidents::sla::IncidentSlaBreachType::{Resolution, Response};
use ou_domain_incidents::sla::{
    IncidentSlaBreachCheck, IncidentSlaBreachType, IncidentSlaEngine as Sla, IncidentSlaRecord,
    IncidentSlaStatus as Status, DEFAULT_AT_RISK_THRESHOLD_IN_PERCENTAGE,
};
use ou_domain_incidents::state::{StateTimelineRecordKind as Kind, StateTimelineRow};

const INC: &str = "d1111111-1111-4111-8111-111111111111";

fn row(state_id: &str, starts_at: DateTime<Utc>, is_created: bool) -> StateTimelineRow {
    StateTimelineRow {
        id: format!("{state_id}-{}", starts_at.timestamp()),
        project_id: PROJ.to_string(),
        record_kind: Kind::Incident,
        record_id: INC.to_string(),
        state_id: state_id.to_string(),
        state_name: String::new(),
        is_created_state: is_created,
        is_resolved_state: state_id == ST_RES,
        starts_at,
        ends_at: None,
        deleted_at: None,
    }
}

const RULE: &str = "a5a00001-0000-4000-8000-000000000001";

fn sla(id: &str, started: DateTime<Utc>) -> IncidentSlaRecord {
    IncidentSlaRecord {
        id: id.to_string(),
        project_id: PROJ.to_string(),
        incident_id: INC.to_string(),
        incident_sla_rule_id: RULE.to_string(),
        sla_started_at: started,
        response_deadline: None,
        resolution_deadline: None,
        responded_at: None,
        resolved_at: None,
        status: Status::OnTrack,
    }
}

// ---------------------------------------------------------------------------
// When the incident was responded to and resolved
// ---------------------------------------------------------------------------

#[test]
fn an_incident_is_responded_to_by_its_first_acknowledged_row() -> TestResult {
    let t0 = at(2026, 4, 1, 9, 0)?;
    // A state of the project's own before the acknowledged one is no response.
    let triage = "c8888888-8888-4888-8888-888888888888";
    let mut states = three_states();
    for state in &mut states {
        state.is_acknowledged_state = state.id == ST_ACK;
    }
    states.push(state(triage, "In triage", Some(1), false, false));
    let timeline = [
        row(ST_RES, t0 + Duration::minutes(30), false),
        row(ST_CREATED, t0, true),
        row(triage, t0 + Duration::minutes(5), false),
        row(ST_ACK, t0 + Duration::minutes(10), false),
    ];
    assert_eq!(
        Sla::get_responded_at(&timeline, &states),
        Some(t0 + Duration::minutes(10))
    );
    // Resolved without being acknowledged first, it was responded to then.
    assert_eq!(
        Sla::get_responded_at(&timeline[..3], &states),
        Some(t0 + Duration::minutes(30))
    );
    assert_eq!(Sla::get_responded_at(&timeline[1..3], &states), None);
    Ok(())
}

#[test]
fn an_incident_is_resolved_by_its_latest_resolve() -> TestResult {
    let t0 = at(2026, 4, 1, 9, 0)?;
    let states = three_states();
    assert_eq!(
        Sla::get_resolved_at(&[row(ST_CREATED, t0, true)], &states),
        None
    );
    // Reopened and resolved again: the second resolve.
    let timeline = [
        row(ST_CREATED, t0, true),
        row(ST_RES, t0 + Duration::minutes(20), false),
        row(ST_ACK, t0 + Duration::minutes(40), false),
        row(ST_RES, t0 + Duration::minutes(60), false),
    ];
    assert_eq!(
        Sla::get_resolved_at(&timeline, &states),
        Some(t0 + Duration::minutes(60))
    );
    Ok(())
}

#[test]
fn moving_on_from_one_resolved_state_to_another_is_no_new_resolve() -> TestResult {
    // ResolvedStateUtil.getResolutionRows: Closed, placed after Resolved, is resolved
    // too, so the incident was resolved when it reached Resolved.
    let t0 = at(2026, 4, 1, 9, 0)?;
    let mut states = three_states();
    states.push(state(ST_CLOSED, "Closed", Some(4), false, false));
    let timeline = [
        row(ST_CREATED, t0, true),
        row(ST_RES, t0 + Duration::minutes(20), false),
        row(ST_CLOSED, t0 + Duration::minutes(50), false),
    ];
    assert_eq!(
        Sla::get_resolved_at(&timeline, &states),
        Some(t0 + Duration::minutes(20))
    );
    Ok(())
}

#[test]
fn a_row_is_resolved_by_the_projects_states_not_by_what_it_stored() -> TestResult {
    // A row whose state the project no longer has is in no resolved state, whatever
    // flag it was saved with.
    let t0 = at(2026, 4, 1, 9, 0)?;
    let mut gone = row(
        "c9999999-9999-4999-8999-999999999999",
        t0 + Duration::minutes(5),
        false,
    );
    gone.is_resolved_state = true;
    assert_eq!(
        Sla::get_resolved_at(&[row(ST_CREATED, t0, true), gone], &three_states()),
        None
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// IncidentSlaStartUtil.compute
// ---------------------------------------------------------------------------

#[test]
fn an_sla_starts_when_the_incident_was_declared_with_its_deadlines() -> TestResult {
    let t0 = at(2026, 4, 1, 9, 0)?;
    let created = t0 + Duration::minutes(3);
    let start = Sla::compute_start(Some(t0), created, Some(15), Some(240), None, None, t0);
    assert_eq!(start.sla_started_at, t0);
    assert_eq!(start.response_deadline, Some(t0 + Duration::minutes(15)));
    assert_eq!(start.resolution_deadline, Some(t0 + Duration::minutes(240)));
    assert_eq!(start.status, Status::OnTrack);
    assert_eq!((start.responded_at, start.resolved_at), (None, None));
    // Undeclared: from its creation. A budget of 0 is none.
    let undeclared = Sla::compute_start(None, created, Some(0), None, None, None, t0);
    assert_eq!(undeclared.sla_started_at, created);
    assert_eq!(
        (undeclared.response_deadline, undeclared.resolution_deadline),
        (None, None)
    );
    Ok(())
}

#[test]
fn a_negative_budget_is_a_deadline_before_the_start() -> TestResult {
    // Node reads a budget as set when it is truthy: -10 minutes is a deadline 10
    // minutes before the SLA starts, at start and when the rule changes.
    let t0 = at(2026, 4, 1, 9, 0)?;
    let start = Sla::compute_start(Some(t0), t0, Some(-10), Some(-1), None, None, t0);
    assert_eq!(start.response_deadline, Some(t0 - Duration::minutes(10)));
    assert_eq!(start.resolution_deadline, Some(t0 - Duration::minutes(1)));
    let new_rule = "a5a00002-0000-4000-8000-000000000002";
    let mut record = sla("5a000001-0000-4000-8000-000000000001", t0);
    assert!(Sla::recalculate_deadlines(
        &mut record,
        new_rule,
        Some(-5),
        None
    ));
    assert_eq!(record.response_deadline, Some(t0 - Duration::minutes(5)));
    Ok(())
}

#[test]
fn a_resolved_incident_starts_its_sla_met_or_breached() -> TestResult {
    let t0 = at(2026, 4, 1, 9, 0)?;
    let m = Duration::minutes;
    let compute = |responded: Option<i64>, resolved: i64| {
        Sla::compute_start(
            Some(t0),
            t0,
            Some(15),
            Some(60),
            responded.map(|r| t0 + m(r)),
            Some(t0 + m(resolved)),
            t0 + m(500),
        )
        .status
    };
    assert_eq!(compute(Some(5), 30), Status::Met);
    assert_eq!(compute(Some(5), 90), Status::ResolutionBreached);
    assert_eq!(compute(Some(20), 30), Status::ResponseBreached);
    assert_eq!(compute(Some(20), 90), Status::ResolutionBreached);
    // Responded exactly at the deadline: not before it.
    assert_eq!(compute(Some(15), 30), Status::ResponseBreached);
    // No deadlines: met.
    let none = Sla::compute_start(Some(t0), t0, None, None, None, Some(t0 + m(900)), t0);
    assert_eq!(none.status, Status::Met);
    Ok(())
}

#[test]
fn an_incident_resolved_without_a_response_meets_its_response_deadline() -> TestResult {
    // IncidentSlaStartUtil.compute: responseMet = !responseDeadline || !respondedAt || ...
    let t0 = at(2026, 4, 1, 9, 0)?;
    let m = Duration::minutes;
    let start = Sla::compute_start(Some(t0), t0, Some(15), Some(60), None, Some(t0 + m(30)), t0);
    assert_eq!(start.status, Status::Met);
    let late = Sla::compute_start(Some(t0), t0, Some(15), Some(60), None, Some(t0 + m(61)), t0);
    assert_eq!(late.status, Status::ResolutionBreached);
    Ok(())
}

#[test]
fn a_responded_open_incident_starts_its_sla_breached_at_risk_or_on_track() -> TestResult {
    let t0 = at(2026, 4, 1, 9, 0)?;
    let m = Duration::minutes;
    let compute = |now: i64| {
        Sla::compute_start(
            Some(t0),
            t0,
            None,
            Some(100),
            Some(t0 + m(1)),
            None,
            t0 + m(now),
        )
        .status
    };
    assert_eq!(compute(101), Status::ResolutionBreached);
    assert_eq!(compute(80), Status::AtRisk);
    assert_eq!(compute(79), Status::OnTrack);
    // No resolution deadline, or not responded yet: on track.
    let no_deadline = Sla::compute_start(Some(t0), t0, Some(5), None, Some(t0), None, t0 + m(99));
    assert_eq!(no_deadline.status, Status::OnTrack);
    let unanswered = Sla::compute_start(Some(t0), t0, None, Some(100), None, None, t0 + m(99));
    assert_eq!(unanswered.status, Status::OnTrack);

    // Responded to after its response deadline: missed, as it is said to be once it is resolved.
    // A missed resolution deadline goes first.
    let answered = |responded: i64, resolution: Option<i64>, now: i64| {
        let responded_at = Some(t0 + m(responded));
        Sla::compute_start(
            Some(t0),
            t0,
            Some(15),
            resolution,
            responded_at,
            None,
            t0 + m(now),
        )
        .status
    };
    assert_eq!(answered(40, Some(480), 60), Status::ResponseBreached);
    assert_eq!(answered(40, Some(480), 470), Status::ResponseBreached);
    assert_eq!(answered(40, None, 60), Status::ResponseBreached);
    assert_eq!(answered(40, Some(480), 481), Status::ResolutionBreached);
    assert_eq!(answered(15, Some(480), 60), Status::OnTrack);
    Ok(())
}

// ---------------------------------------------------------------------------
// IncidentSlaService: responded, resolved, the rule changed
// ---------------------------------------------------------------------------

#[test]
fn an_sla_is_responded_to_once_and_never_after_it_is_resolved() -> TestResult {
    let t0 = at(2026, 4, 1, 9, 0)?;
    let mut open = sla("5a000001-0000-4000-8000-000000000001", t0);
    assert!(Sla::mark_responded(&mut open, t0 + Duration::minutes(5)));
    assert!(!Sla::mark_responded(&mut open, t0 + Duration::minutes(9)));
    assert_eq!(open.responded_at, Some(t0 + Duration::minutes(5)));
    let mut done = sla("5a000002-0000-4000-8000-000000000002", t0);
    done.resolved_at = Some(t0);
    assert!(!Sla::mark_responded(&mut done, t0 + Duration::minutes(5)));
    assert_eq!(done.responded_at, None);
    Ok(())
}

#[test]
fn an_sla_resolved_takes_its_final_status() -> TestResult {
    let t0 = at(2026, 4, 1, 9, 0)?;
    let m = Duration::minutes;
    let resolve = |responded: Option<i64>, resolved: i64| {
        let mut record = sla("5a000001-0000-4000-8000-000000000001", t0);
        record.response_deadline = Some(t0 + m(15));
        record.resolution_deadline = Some(t0 + m(60));
        record.responded_at = responded.map(|r| t0 + m(r));
        let status = Sla::mark_resolved(&mut record, t0 + m(resolved));
        assert_eq!(record.status, status);
        assert_eq!(record.resolved_at, Some(t0 + m(resolved)));
        status
    };
    assert_eq!(resolve(Some(5), 30), Status::Met);
    // Responded exactly at the deadline: not after it.
    assert_eq!(resolve(Some(15), 30), Status::Met);
    assert_eq!(resolve(Some(20), 30), Status::ResponseBreached);
    assert_eq!(resolve(None, 10), Status::Met);
    assert_eq!(resolve(None, 30), Status::ResponseBreached);
    assert_eq!(resolve(Some(20), 61), Status::ResolutionBreached);
    // No deadlines: met.
    let mut free = sla("5a000002-0000-4000-8000-000000000002", t0);
    assert_eq!(Sla::mark_resolved(&mut free, t0 + m(999)), Status::Met);
    Ok(())
}

#[test]
fn an_sla_takes_the_deadlines_of_a_new_rule_while_it_is_open() -> TestResult {
    let t0 = at(2026, 4, 1, 9, 0)?;
    let new_rule = "A5A00002-0000-4000-8000-000000000002";
    let move_to = |record: &mut IncidentSlaRecord, rule: &str| {
        Sla::recalculate_deadlines(record, rule, Some(30), Some(0))
    };

    let mut record = sla("5a000001-0000-4000-8000-000000000001", t0);
    record.resolution_deadline = Some(t0 + Duration::minutes(10));
    // The same rule: nothing changes.
    assert!(!move_to(&mut record, &RULE.to_uppercase()));
    assert!(move_to(&mut record, new_rule));
    assert_eq!(
        record.incident_sla_rule_id,
        "a5a00002-0000-4000-8000-000000000002"
    );
    assert_eq!(record.response_deadline, Some(t0 + Duration::minutes(30)));
    assert_eq!(record.resolution_deadline, None);
    // A resolved SLA keeps what it had.
    let mut done = sla("5a000002-0000-4000-8000-000000000002", t0);
    done.resolved_at = Some(t0);
    assert!(!move_to(&mut done, new_rule));
    assert_eq!(done.incident_sla_rule_id, RULE);
    Ok(())
}

// ---------------------------------------------------------------------------
// IncidentSlaDue.getBreachCheck
// ---------------------------------------------------------------------------

fn check(
    record: &IncidentSlaRecord,
    threshold: Option<i32>,
    now: DateTime<Utc>,
) -> Option<(Status, Option<IncidentSlaBreachType>)> {
    Sla::evaluate_breach_check(record, threshold, now).map(
        |IncidentSlaBreachCheck {
             new_status,
             breach_type,
         }| (new_status, breach_type),
    )
}

#[test]
fn an_unanswered_sla_is_breached_once_its_response_deadline_passes() -> TestResult {
    let t0 = at(2026, 4, 1, 9, 0)?;
    let m = Duration::minutes;
    let mut record = sla("5a000001-0000-4000-8000-000000000001", t0);
    record.response_deadline = Some(t0 + m(100));
    assert_eq!(
        check(&record, None, t0 + m(101)),
        Some((
            Status::ResponseBreached,
            Some(IncidentSlaBreachType::Response)
        ))
    );
    // At risk once the default 80% of the time has passed.
    assert_eq!(
        check(&record, None, t0 + m(80)),
        Some((Status::AtRisk, None))
    );
    assert_eq!(check(&record, Some(0), t0 + m(79)), None);
    // The rule's own threshold.
    assert_eq!(
        check(&record, Some(50), t0 + m(50)),
        Some((Status::AtRisk, None))
    );
    // Already at risk: nothing new until the deadline passes.
    record.status = Status::AtRisk;
    assert_eq!(check(&record, None, t0 + m(90)), None);
    // Answered, or breached already: nothing.
    record.responded_at = Some(t0 + m(10));
    assert_eq!(check(&record, None, t0 + m(101)), None);
    record.responded_at = None;
    record.status = Status::ResponseBreached;
    assert_eq!(check(&record, None, t0 + m(101)), None);
    Ok(())
}

#[test]
fn a_missed_resolution_deadline_takes_precedence() -> TestResult {
    let t0 = at(2026, 4, 1, 9, 0)?;
    let m = Duration::minutes;
    let mut record = sla("5a000001-0000-4000-8000-000000000001", t0);
    record.response_deadline = Some(t0 + m(10));
    record.resolution_deadline = Some(t0 + m(100));
    assert_eq!(
        check(&record, None, t0 + m(101)),
        Some((
            Status::ResolutionBreached,
            Some(IncidentSlaBreachType::Resolution)
        ))
    );
    // The response deadline passed, the resolution one not yet: response breached,
    // not at risk for resolution.
    assert_eq!(
        check(&record, None, t0 + m(90)),
        Some((
            Status::ResponseBreached,
            Some(IncidentSlaBreachType::Response)
        ))
    );
    // Responded: at risk for resolution once 80% has passed.
    record.responded_at = Some(t0 + m(5));
    assert_eq!(
        check(&record, None, t0 + m(80)),
        Some((Status::AtRisk, None))
    );
    assert_eq!(check(&record, None, t0 + m(79)), None);
    // A response-breached SLA still breaches its resolution deadline.
    record.status = Status::ResponseBreached;
    assert_eq!(check(&record, None, t0 + m(90)), None);
    assert_eq!(
        check(&record, None, t0 + m(101)),
        Some((
            Status::ResolutionBreached,
            Some(IncidentSlaBreachType::Resolution)
        ))
    );
    record.status = Status::ResolutionBreached;
    assert_eq!(check(&record, None, t0 + m(500)), None);
    // No deadlines: nothing to check.
    let free = sla("5a000002-0000-4000-8000-000000000002", t0);
    assert_eq!(check(&free, None, t0 + m(500)), None);
    assert_eq!(DEFAULT_AT_RISK_THRESHOLD_IN_PERCENTAGE, 80);
    Ok(())
}

#[test]
fn the_deadlines_give_an_open_sla_its_status_whatever_it_said() -> TestResult {
    let t0 = at(2026, 4, 1, 9, 0)?;
    let m = Duration::minutes;
    // When it was responded to, how long it is open, its status then, and what it missed.
    for (responded, open_for, status, missed) in [
        (None, 79, Status::OnTrack, None),
        (None, 80, Status::AtRisk, None),
        (None, 101, Status::ResponseBreached, Some(Response)),
        (Some(100), 101, Status::OnTrack, None),
        (Some(101), 200, Status::ResponseBreached, Some(Response)),
        (Some(100), 800, Status::AtRisk, None),
        (None, 1001, Status::ResolutionBreached, Some(Resolution)),
        (
            Some(101),
            1001,
            Status::ResolutionBreached,
            Some(Resolution),
        ),
    ] {
        for said in [
            Status::OnTrack,
            Status::AtRisk,
            Status::ResponseBreached,
            Status::ResolutionBreached,
        ] {
            let mut record = sla("5a000001-0000-4000-8000-000000000001", t0);
            record.response_deadline = Some(t0 + m(100));
            record.resolution_deadline = Some(t0 + m(1000));
            record.responded_at = responded.map(|minutes| t0 + m(minutes));
            record.status = said;
            let check = Sla::status_by_deadlines(&record, None, t0 + m(open_for));
            assert_eq!(
                (check.new_status, check.breach_type),
                (status, missed),
                "{said:?}, open for {open_for} minutes, responded to after {responded:?}"
            );
        }
    }
    // By the rule's own threshold, and with no deadline at all.
    let mut record = sla("5a000001-0000-4000-8000-000000000001", t0);
    record.status = Status::ResolutionBreached;
    let of = |record: &IncidentSlaRecord| {
        Sla::status_by_deadlines(record, Some(50), t0 + m(50)).new_status
    };
    assert_eq!(of(&record), Status::OnTrack);
    record.resolution_deadline = Some(t0 + m(100));
    assert_eq!(of(&record), Status::AtRisk);
    Ok(())
}

#[test]
fn an_sla_says_which_missed_deadline_its_owners_were_told_of() -> TestResult {
    let t0 = at(2026, 4, 1, 9, 0)?;
    let m = Duration::minutes;
    let mut record = sla("5a000001-0000-4000-8000-000000000001", t0);
    record.resolution_deadline = Some(t0 + m(60));
    // Its status, when the owners were first told of a deadline, and which they were told of when
    // it has a response deadline.
    for (status, first_told, of_response, of_resolution) in [
        (Status::OnTrack, None, false, false),
        // Of one it had by another rule.
        (Status::OnTrack, Some(16), false, false),
        (Status::AtRisk, None, false, false),
        // The notice may still be on its way.
        (Status::ResponseBreached, None, true, false),
        (Status::ResponseBreached, Some(16), true, false),
        (Status::ResolutionBreached, Some(16), true, true),
        // Both were missed when it was looked at: they were told of the worse one.
        (Status::ResolutionBreached, Some(61), false, true),
        (Status::ResolutionBreached, None, false, true),
    ] {
        record.status = status;
        record.response_deadline = Some(t0 + m(15));
        let first_told_at = first_told.map(|minutes| t0 + m(minutes));
        let told =
            |record: &IncidentSlaRecord, missed| Sla::was_told_of(record, missed, first_told_at);
        assert_eq!(
            (told(&record, Response), told(&record, Resolution)),
            (of_response, of_resolution),
            "{status:?}, first told after {first_told:?}"
        );
        if status == Status::ResolutionBreached {
            record.response_deadline = None;
            assert!(!told(&record, Response), "there was none to miss");
        }
    }
    Ok(())
}

#[test]
fn deadlines_are_kept_or_missed_by_the_second() -> TestResult {
    // OneUptimeDate.isBefore / isAfter compare whole seconds (moment, "seconds"):
    // a time within a deadline's second is neither before it nor after it.
    let t0 = at(2026, 4, 1, 9, 0)?;
    let deadline = t0 + Duration::minutes(60);
    let half = Duration::milliseconds(500);
    // Declared at 09:00:00.700: resolved at 10:00:00.200 is not before 10:00:00.700.
    let declared = t0 + Duration::milliseconds(700);
    let within = Sla::compute_start(
        Some(declared),
        t0,
        None,
        Some(60),
        None,
        Some(deadline + Duration::milliseconds(200)),
        t0,
    );
    assert_eq!(within.status, Status::ResolutionBreached);
    let second_before = Sla::compute_start(
        Some(declared),
        t0,
        None,
        Some(60),
        None,
        Some(deadline - Duration::milliseconds(100)),
        t0,
    );
    assert_eq!(second_before.status, Status::Met);
    let open = Sla::compute_start(
        Some(t0),
        t0,
        None,
        Some(60),
        Some(t0),
        None,
        deadline + half,
    );
    assert_eq!(open.status, Status::AtRisk);

    let mut record = sla("5a000001-0000-4000-8000-000000000001", t0);
    record.response_deadline = Some(t0 + Duration::minutes(15));
    record.resolution_deadline = Some(deadline);
    record.responded_at = Some(t0 + Duration::minutes(15) + half);
    assert_eq!(
        Sla::mark_resolved(&mut record, deadline + half),
        Status::Met
    );

    let mut unanswered = sla("5a000002-0000-4000-8000-000000000002", t0);
    unanswered.response_deadline = Some(t0 + Duration::minutes(15));
    unanswered.status = Status::AtRisk;
    assert_eq!(
        check(&unanswered, None, t0 + Duration::minutes(15) + half),
        None
    );
    let mut answered = sla("5a000003-0000-4000-8000-000000000003", t0);
    answered.resolution_deadline = Some(deadline);
    answered.status = Status::AtRisk;
    assert_eq!(check(&answered, None, deadline + half), None);
    Ok(())
}

#[test]
fn a_deadline_less_than_a_minute_from_the_start_is_divided_by_as_javascript_divides() -> TestResult
{
    // getBreachCheck divides the minutes passed by the minutes to the deadline with no
    // guard: 0 whole minutes to the deadline puts an SLA a minute or more in at risk
    // (Infinity), and leaves one at its start on track (NaN).
    let t0 = at(2026, 4, 1, 9, 0)?;
    let mut record = sla("5a000001-0000-4000-8000-000000000001", t0);
    record.response_deadline = Some(t0 - Duration::seconds(30));
    assert_eq!(
        check(&record, Some(1000), t0 - Duration::minutes(2)),
        Some((Status::AtRisk, None))
    );
    assert_eq!(check(&record, None, t0 - Duration::seconds(40)), None);
    let mut answered = sla("5a000002-0000-4000-8000-000000000002", t0);
    answered.resolution_deadline = Some(t0 - Duration::seconds(30));
    answered.responded_at = Some(t0);
    assert_eq!(
        check(&answered, None, t0 - Duration::minutes(2)),
        Some((Status::AtRisk, None))
    );
    Ok(())
}

#[test]
fn the_engine_debug_names_it() {
    assert_eq!(format!("{:?}", Sla), "IncidentSlaEngine");
}
