use chrono::{DateTime, Duration};
use uuid::Uuid;

use super::{waiting, Problem, Says, KINDS};
use crate::insight_scan::{PORTED_INSIGHT_TYPES, SEVERITY_HIGH, SEVERITY_MEDIUM};
use crate::telemetry_ai::lanes::{FixVerdict, TelemetryAiLane};

/// The services: the shop calls the orders, which call the payments.
const SHOP: u128 = 1;
const ORDERS: u128 = 2;
const PAYMENTS: u128 = 3;

/// The names of some kinds.
const DEPLOY: &str = "DeployRegression";
const FLAG: &str = "FeatureFlagRegression";
const EXCEPTION: &str = "NewException";
const EXCEPTION_AGAIN: &str = "ExceptionSpike";
const FAILING: &str = "TraceFailingOperation";
const SLOWER: &str = "TraceLatencyRegression";
const LOGGED: &str = "LogErrorPattern";
const MORE_LOGS: &str = "ErrorLogSpike";

fn shop_calls_orders_calls_payments(caller: Uuid, called: Uuid) -> bool {
    [(SHOP, ORDERS), (ORDERS, PAYMENTS)].contains(&(caller.as_u128(), called.as_u128()))
}

/// A problem of a kind in a service, that began this many minutes after midnight.
fn problem(insight_type: &str, place: u128, minute: i64, says: Says) -> Problem {
    Problem {
        id: Uuid::nil(),
        insight_type: insight_type.to_string(),
        severity: SEVERITY_MEDIUM.to_string(),
        place: Some(Uuid::from_u128(place)),
        is_set_apart: false,
        says,
        began: DateTime::UNIX_EPOCH + Duration::minutes(minute),
        was_there_before: false,
        keeps_its_place: false,
        behind: None,
    }
}

fn error(kind: &str, message: &str) -> Says {
    Says::Error {
        kind: kind.to_string(),
        message: message.to_string(),
    }
}

fn type_error() -> Says {
    error(
        "TypeError",
        "Cannot read properties of undefined (reading 'total')",
    )
}

fn text(text: &str) -> Says {
    Says::Text(text.to_string())
}

fn change(what: &str) -> Says {
    Says::Change(what.to_string())
}

/// For each of the `problems` the place in the list of the one it waits behind. The order they
/// come in changes nothing.
fn behind_with(
    problems: &[Problem],
    calls: &dyn Fn(Uuid, Uuid) -> bool,
) -> Result<Vec<Option<usize>>, String> {
    let mut problems = problems.to_vec();
    for (index, problem) in problems.iter_mut().enumerate() {
        problem.id = Uuid::from_u128(100 + index as u128);
    }
    let read = |order: &[&Problem]| -> Vec<Option<usize>> {
        let waiting = waiting(order, calls);
        let place = |id: &Uuid| problems.iter().position(|problem| problem.id == *id);
        problems
            .iter()
            .map(|problem| waiting.get(&problem.id).and_then(place))
            .collect()
    };
    let mut order: Vec<&Problem> = problems.iter().collect();
    let first = read(&order);
    for turn in 0..problems.len() {
        order.rotate_left(1);
        if turn % 2 == 0 {
            order.reverse();
        }
        let again = read(&order);
        if again != first {
            return Err(format!("{first:?} in one order, {again:?} in another"));
        }
    }
    Ok(first)
}

fn behind(problems: &[Problem]) -> Result<Vec<Option<usize>>, String> {
    behind_with(problems, &shop_calls_orders_calls_payments)
}

#[test]
fn what_one_cause_shows_as_waits_behind_what_names_it_best() -> Result<(), String> {
    // An exception, the request that fails with it, its log line, and more error logs.
    let mut found = vec![
        problem(MORE_LOGS, ORDERS, 20, Says::Nothing),
        problem(LOGGED, ORDERS, 50, text("ERROR order <num> TypeError: Cannot read properties of undefined (reading \\\"total\\\") at sum")),
        problem(FAILING, ORDERS, 60, type_error()),
        problem(EXCEPTION, ORDERS, 0, type_error()),
        problem(SLOWER, ORDERS, 30, Says::Nothing),
    ];
    // How severe each is changes nothing.
    for severe in 0..found.len() {
        for problem in &mut found {
            problem.severity = SEVERITY_MEDIUM.to_string();
        }
        found[severe].severity = SEVERITY_HIGH.to_string();
        assert_eq!(
            behind(&found)?,
            [Some(3), Some(3), Some(3), None, Some(3)],
            "{severe}"
        );
    }

    // Alone, each is in front.
    for alone in &found {
        assert_eq!(behind(std::slice::from_ref(alone))?, [None]);
    }
    assert!(behind(&[])?.is_empty());
    Ok(())
}

#[test]
fn all_that_goes_wrong_in_a_service_at_one_time_takes_one_row() -> Result<(), String> {
    for (first, kinds) in KINDS.iter().enumerate() {
        let found: Vec<Problem> = KINDS[first..]
            .iter()
            .filter_map(|kinds| kinds.first())
            .map(|kind| problem(kind, ORDERS, 0, Says::Nothing))
            .collect();
        let mut expected = vec![Some(0); found.len()];
        expected[0] = None;
        assert_eq!(behind(&found)?, expected, "{kinds:?} first");
    }
    Ok(())
}

#[test]
fn two_problems_belong_together_by_the_error_they_show_or_by_when_they_began() -> Result<(), String>
{
    let days = 5 * 24 * 60;
    for (name, first, other, waits) in [
        (
            "within 90 minutes",
            (EXCEPTION, Says::Nothing),
            (90, Says::Nothing),
            true,
        ),
        (
            "90 minutes earlier",
            (EXCEPTION, Says::Nothing),
            (-90, Says::Nothing),
            true,
        ),
        (
            "later than that",
            (EXCEPTION, Says::Nothing),
            (91, Says::Nothing),
            false,
        ),
        (
            "earlier than that",
            (EXCEPTION, Says::Nothing),
            (-91, Says::Nothing),
            false,
        ),
        (
            "the same error",
            (EXCEPTION, type_error()),
            (days, type_error()),
            true,
        ),
        (
            "the same error, answered with its message",
            (EXCEPTION, type_error()),
            (
                days,
                text("Cannot read properties of undefined (reading 'total')"),
            ),
            true,
        ),
        (
            "an error of another type",
            (EXCEPTION, type_error()),
            (
                0,
                error(
                    "RangeError",
                    "Cannot read properties of undefined (reading 'total')",
                ),
            ),
            false,
        ),
        (
            "an error with another message",
            (EXCEPTION, type_error()),
            (0, error("TypeError", "order.total is not a function")),
            false,
        ),
        // Nobody can tell whether it is the same: when it began decides.
        (
            "no message",
            (EXCEPTION, type_error()),
            (30, error("TypeError", "")),
            true,
        ),
        (
            "no message, later",
            (EXCEPTION, type_error()),
            (days, error("TypeError", "")),
            false,
        ),
        (
            "another text",
            (EXCEPTION, type_error()),
            (30, text("HTTP 500")),
            true,
        ),
        (
            "another text, later",
            (EXCEPTION, type_error()),
            (days, text("HTTP 500")),
            false,
        ),
        // Too short to tell one error from another, and all of it a value that changes.
        (
            "a short message",
            (EXCEPTION, error("Error", "not found")),
            (days, text("user not found")),
            false,
        ),
        (
            "a number",
            (EXCEPTION, error("Error", "1234567890123")),
            (days, text("1234567890123")),
            false,
        ),
        // A log line folds the numbers of a message that an exception keeps.
        (
            "a message with numbers",
            (
                EXCEPTION,
                error("AxiosError", "Request failed with status code 502"),
            ),
            (
                days,
                text("<timestamp> error: Request failed with status code <num> <url>"),
            ),
            true,
        ),
        // One text in the other, whichever is the longer.
        (
            "a text in a line",
            (FAILING, text("the provider refused the card")),
            (days, text("ERROR the provider refused the card of <email>")),
            true,
        ),
        (
            "a line in a text",
            (
                FAILING,
                text("payment <uuid>: the provider refused the card"),
            ),
            (days, text("the provider refused the card")),
            true,
        ),
        (
            "a long message that was cut",
            (
                EXCEPTION,
                error("Error", &"no space left on device ".repeat(100)),
            ),
            (days, error("Error", &"no space left on device ".repeat(80))),
            true,
        ),
    ] {
        let (minute, says) = other;
        let kind = if first.0 == EXCEPTION {
            FAILING
        } else {
            LOGGED
        };
        let found = [
            problem(first.0, ORDERS, 0, first.1),
            problem(kind, ORDERS, minute, says),
        ];
        assert_eq!(behind(&found)?, [None, waits.then_some(0)], "{name}");
    }
    Ok(())
}

#[test]
fn of_a_place_known_for_less_than_90_minutes_nobody_can_tell_what_began_when() -> Result<(), String>
{
    let first_look = DateTime::UNIX_EPOCH;
    assert!(Problem::may_be_older(first_look, first_look));
    assert!(Problem::may_be_older(
        first_look + Duration::minutes(89),
        first_look
    ));
    assert!(!Problem::may_be_older(
        first_look + Duration::minutes(90),
        first_look
    ));

    // Of all that was wrong when the first telemetry came, only the same error is one cause.
    for (first, other) in [(true, true), (true, false), (false, true)] {
        for (says, waits) in [(Says::Nothing, false), (type_error(), true)] {
            let mut found = [
                problem(EXCEPTION, ORDERS, 0, type_error()),
                problem(FAILING, ORDERS, 5, says),
            ];
            found[0].was_there_before = first;
            found[1].was_there_before = other;
            assert_eq!(behind(&found)?, [None, waits.then_some(0)]);
        }
    }
    Ok(())
}

#[test]
fn two_of_one_kind_on_one_place_are_two_faults() -> Result<(), String> {
    for insight_type in PORTED_INSIGHT_TYPES {
        for says in [Says::Nothing, type_error(), change("4bf92f3")] {
            let found = [
                problem(insight_type, ORDERS, 0, says.clone()),
                problem(insight_type, ORDERS, 0, says),
            ];
            assert_eq!(behind(&found)?, [None, None], "{insight_type}");
        }
    }
    // A new exception where another one goes on: each its own fault, and one of them that comes
    // more often later is still the one that was new.
    let other = || error("RangeError", "Invalid array length");
    let found = [
        problem(EXCEPTION, ORDERS, 0, type_error()),
        problem(EXCEPTION_AGAIN, ORDERS, 10, other()),
        problem(EXCEPTION_AGAIN, ORDERS, 3000, type_error()),
        problem(EXCEPTION_AGAIN, ORDERS, 20, error("RangeError", "")),
        problem(FAILING, ORDERS, 15, other()),
    ];
    assert_eq!(behind(&found)?, [None, None, Some(0), None, Some(1)]);
    Ok(())
}

#[test]
fn the_callers_of_a_service_wait_behind_what_goes_wrong_in_it() -> Result<(), String> {
    let failed = |status: &str| text(&format!("Request failed with status code {status}"));
    for (name, problems, expected) in [
        (
            "one that is called by nobody that has a problem",
            vec![
                (EXCEPTION, SHOP, 0, Says::Nothing),
                (EXCEPTION, PAYMENTS, 0, Says::Nothing),
            ],
            vec![None, None],
        ),
        (
            "the caller of the one that raises an exception, whatever it says itself",
            vec![
                (FAILING, SHOP, 5, failed("500")),
                (EXCEPTION, ORDERS, 0, type_error()),
            ],
            vec![Some(1), None],
        ),
        (
            "two of one kind: the called one, though it is found later",
            vec![
                (FAILING, SHOP, 0, failed("500")),
                (FAILING, ORDERS, 60, Says::Nothing),
            ],
            vec![Some(1), None],
        ),
        (
            "an exception of the caller, though another kind names less",
            vec![
                (EXCEPTION, SHOP, 0, type_error()),
                (MORE_LOGS, ORDERS, 0, Says::Nothing),
            ],
            vec![None, None],
        ),
        (
            "the called one behind its caller",
            vec![
                (EXCEPTION, SHOP, 0, type_error()),
                (FAILING, ORDERS, 0, Says::Nothing),
            ],
            vec![None, None],
        ),
        (
            "the exception that the caller raises for it",
            vec![
                (EXCEPTION, SHOP, 15, failed("500")),
                (EXCEPTION, ORDERS, 0, type_error()),
            ],
            vec![Some(1), None],
        ),
        (
            "an exception that the caller raised first only later",
            vec![
                (EXCEPTION, SHOP, 16, failed("500")),
                (EXCEPTION, ORDERS, 0, type_error()),
            ],
            vec![None, None],
        ),
        (
            "one that comes more often since, which an hourly count finds",
            vec![
                (EXCEPTION_AGAIN, SHOP, 60, failed("500")),
                (EXCEPTION, ORDERS, 0, type_error()),
            ],
            vec![Some(1), None],
        ),
        (
            "hours apart",
            vec![
                (FAILING, SHOP, 91, failed("500")),
                (EXCEPTION, ORDERS, 0, type_error()),
            ],
            vec![None, None],
        ),
        (
            "hours apart, with the error handed on",
            vec![
                (FAILING, SHOP, 6000, type_error()),
                (EXCEPTION, ORDERS, 0, type_error()),
            ],
            vec![Some(1), None],
        ),
        (
            "along the calls",
            vec![
                (EXCEPTION, SHOP, 2, failed("502")),
                (MORE_LOGS, SHOP, 10, Says::Nothing),
                (EXCEPTION, ORDERS, 1, failed("500")),
                (EXCEPTION, PAYMENTS, 0, type_error()),
                (LOGGED, PAYMENTS, 40, Says::Nothing),
            ],
            vec![Some(3), Some(3), Some(3), None, Some(3)],
        ),
        (
            "of no known place",
            vec![
                (FAILING, 0, 0, Says::Nothing),
                (EXCEPTION, 0, 0, Says::Nothing),
            ],
            vec![None, None],
        ),
    ] {
        let mut found: Vec<Problem> = problems
            .into_iter()
            .map(|(kind, place, minute, says)| problem(kind, place, minute, says))
            .collect();
        for problem in &mut found {
            problem.place = problem.place.filter(|place| !place.is_nil());
        }
        // The worse of the two is the caller.
        found[0].severity = SEVERITY_HIGH.to_string();
        assert_eq!(behind(&found)?, expected, "{name}");
    }
    Ok(())
}

#[test]
fn whoever_reads_what_waits_can_read_what_is_in_front() -> Result<(), String> {
    let mut found = [
        problem(EXCEPTION, ORDERS, 0, type_error()),
        problem(FAILING, ORDERS, 5, type_error()),
        problem(FAILING, SHOP, 5, type_error()),
    ];
    assert_eq!(behind(&found)?, [None, Some(0), Some(0)]);
    // The orders are kept from somebody who sees the shop.
    found[0].is_set_apart = true;
    found[1].is_set_apart = true;
    assert_eq!(behind(&found)?, [None, Some(0), None]);
    // The shop is, and everybody reads the orders.
    found[0].is_set_apart = false;
    found[1].is_set_apart = false;
    found[2].is_set_apart = true;
    assert_eq!(behind(&found)?, [None, Some(0), Some(0)]);
    Ok(())
}

#[test]
fn services_that_call_each_other_in_a_circle_have_one_in_front() -> Result<(), String> {
    let circle = |caller: Uuid, called: Uuid| {
        [(SHOP, ORDERS), (ORDERS, PAYMENTS), (PAYMENTS, SHOP)]
            .contains(&(caller.as_u128(), called.as_u128()))
    };
    let mut found = vec![
        problem(EXCEPTION, SHOP, 2, Says::Nothing),
        problem(EXCEPTION, ORDERS, 1, Says::Nothing),
        problem(EXCEPTION, PAYMENTS, 0, Says::Nothing),
        problem(MORE_LOGS, SHOP, 5, Says::Nothing),
    ];
    assert_eq!(
        behind_with(&found, &circle)?,
        [Some(2), Some(2), None, Some(2)]
    );
    // The worst of them is, however late it is found.
    found[0].severity = SEVERITY_HIGH.to_string();
    assert_eq!(
        behind_with(&found, &circle)?,
        [None, Some(0), Some(0), Some(0)]
    );

    let each_other = |_: Uuid, _: Uuid| true;
    assert_eq!(behind_with(&found[1..3], &each_other)?, [Some(1), None]);
    Ok(())
}

#[test]
fn what_a_change_broke_waits_only_behind_the_same_change_to_another_service() -> Result<(), String>
{
    let commit = || change("4bf92f3");
    for (name, first, other, waits) in [
        (
            "one commit, two services",
            (DEPLOY, commit()),
            (DEPLOY, PAYMENTS, 20, commit()),
            true,
        ),
        (
            "one commit, one service",
            (DEPLOY, commit()),
            (DEPLOY, SHOP, 20, commit()),
            false,
        ),
        (
            "one commit, the next day",
            (DEPLOY, commit()),
            (DEPLOY, PAYMENTS, 1440, commit()),
            false,
        ),
        (
            "two commits",
            (DEPLOY, commit()),
            (DEPLOY, ORDERS, 20, change("0c1d2e3")),
            false,
        ),
        (
            "no commit",
            (DEPLOY, Says::Nothing),
            (DEPLOY, ORDERS, 0, Says::Nothing),
            false,
        ),
        (
            "one flag, two services",
            (FLAG, change("new-cart")),
            (FLAG, ORDERS, 20, change("new-cart")),
            true,
        ),
        (
            "a flag after a deploy",
            (DEPLOY, commit()),
            (FLAG, SHOP, 20, change("new-cart")),
            false,
        ),
        (
            "without a commit",
            (DEPLOY, commit()),
            (FLAG, SHOP, 20, Says::Nothing),
            false,
        ),
    ] {
        let (kind, place, minute, says) = other;
        let found = [
            problem(first.0, SHOP, 0, first.1),
            problem(kind, place, minute, says),
        ];
        assert_eq!(behind(&found)?, [None, waits.then_some(0)], "{name}");
    }
    Ok(())
}

#[test]
fn what_began_after_a_deploy_waits_behind_it_and_what_was_there_before_does_not(
) -> Result<(), String> {
    for (kind, minute, waits) in [
        (EXCEPTION, 0, true),
        (EXCEPTION, 90, true),
        (EXCEPTION, 91, false),
        (EXCEPTION, -1, false),
        (FAILING, 30, true),
        (FAILING, -30, false),
        (MORE_LOGS, 30, true),
        ("RumWebVitalsRegression", 30, true),
    ] {
        for (place, reaches) in [(ORDERS, true), (SHOP, true), (PAYMENTS, false)] {
            let found = [
                problem(DEPLOY, ORDERS, 0, change("4bf92f3")),
                problem(kind, place, minute, Says::Nothing),
            ];
            assert_eq!(
                behind(&found)?,
                [None, (waits && reaches).then_some(0)],
                "{kind} {minute} minutes after, in {place}"
            );
        }
        // When a flag was turned on is not known: only that something got worse with it.
        let found = [
            problem(FLAG, ORDERS, 0, change("new-cart")),
            problem(kind, ORDERS, minute, Says::Nothing),
        ];
        assert_eq!(behind(&found)?, [None, (minute != 91).then_some(0)]);
    }

    // The error that was there before keeps what shows it, though the deploy came between.
    let found = [
        problem(DEPLOY, ORDERS, 0, change("4bf92f3")),
        problem(EXCEPTION, ORDERS, -40, type_error()),
        problem(FAILING, ORDERS, 20, type_error()),
        problem(MORE_LOGS, ORDERS, 5, Says::Nothing),
    ];
    assert_eq!(behind(&found)?, [None, None, Some(1), Some(0)]);
    Ok(())
}

/// A finding whose product opens its pull request without asking what broke it says itself what
/// is to be changed. The kinds that ask nobody are on their own as well.
#[test]
fn what_says_itself_what_is_to_be_changed_is_a_cause_of_its_own() -> Result<(), String> {
    for insight_type in PORTED_INSIGHT_TYPES {
        let says_what_to_change = TelemetryAiLane::of_insight_type(insight_type).is_some()
            && FixVerdict::of(insight_type, false, None) == FixVerdict::NotNeeded;
        let is_a_drift = ["MetricDrift", "DataDrift"].contains(&insight_type);
        assert_eq!(
            KINDS.concat().contains(&insight_type),
            !says_what_to_change && !is_a_drift,
            "{insight_type}"
        );
        if says_what_to_change || is_a_drift {
            let found = [
                problem(DEPLOY, ORDERS, 0, change("4bf92f3")),
                problem(EXCEPTION, SHOP, 0, type_error()),
                problem(insight_type, ORDERS, 0, type_error()),
                problem(insight_type, SHOP, 0, type_error()),
                problem("ProductFunnelDrop", PAYMENTS, 0, Says::Nothing),
                problem(insight_type, PAYMENTS, 0, Says::Nothing),
            ];
            assert_eq!(
                behind(&found)?,
                [None, Some(0), None, None, None, None],
                "{insight_type}"
            );
        }
    }
    // Every kind is in the list once.
    let mut listed = KINDS.concat();
    listed.sort_unstable();
    listed.dedup();
    assert_eq!(listed.len(), KINDS.concat().len());
    Ok(())
}

#[test]
fn what_a_person_answered_keeps_its_place_and_others_wait_behind_it() -> Result<(), String> {
    let mut found = [
        problem(EXCEPTION, ORDERS, 0, type_error()),
        problem(FAILING, ORDERS, 5, type_error()),
        problem(LOGGED, ORDERS, 1, Says::Nothing),
    ];
    found[1].keeps_its_place = true;
    assert_eq!(behind(&found)?, [None, None, Some(0)]);
    assert_eq!(behind(&found[1..])?, [None, Some(0)]);
    Ok(())
}

#[test]
fn a_problem_stays_behind_the_one_it_waits_behind_already() -> Result<(), String> {
    // Two new exceptions, and more error logs, which say nothing of either.
    let mut found = [
        problem(EXCEPTION, ORDERS, 0, type_error()),
        problem(
            EXCEPTION,
            ORDERS,
            40,
            error("RangeError", "Invalid array length"),
        ),
        problem(MORE_LOGS, ORDERS, 30, Says::Nothing),
    ];
    // The one that began the closest to it.
    assert_eq!(behind(&found)?, [None, None, Some(1)]);
    found[2].behind = Some(Uuid::from_u128(100));
    assert_eq!(behind(&found)?, [None, None, Some(0)]);
    // Not when that one is closed, nor when it shows the error of the other.
    found[2].behind = Some(Uuid::from_u128(999));
    assert_eq!(behind(&found)?, [None, None, Some(1)]);
    let logged = text("ERROR RangeError: Invalid array length");
    found[2] = Problem {
        behind: Some(Uuid::from_u128(100)),
        ..problem(LOGGED, ORDERS, 5, logged)
    };
    assert_eq!(behind(&found)?, [None, None, Some(1)]);

    // Nor when a deploy of its own service is told of, which is half an hour after the deploy.
    let found = [
        problem(EXCEPTION, ORDERS, 0, type_error()),
        problem(DEPLOY, SHOP, 20, change("4bf92f3")),
        Problem {
            behind: Some(Uuid::from_u128(100)),
            ..problem(MORE_LOGS, SHOP, 25, Says::Nothing)
        },
    ];
    assert_eq!(behind(&found)?, [None, None, Some(1)]);
    Ok(())
}

/// Of several it could wait behind: one that shows its error, else one of its own service, else
/// the one that began the closest to it.
#[test]
fn a_problem_waits_behind_the_one_it_has_the_most_to_do_with() -> Result<(), String> {
    let found = [
        problem(EXCEPTION, ORDERS, -4000, type_error()),
        problem(
            EXCEPTION,
            ORDERS,
            10,
            error("RangeError", "Invalid array length"),
        ),
        // Shows the first error, and began with the second.
        problem(FAILING, SHOP, 12, type_error()),
        // Began with those of the orders, and in the shop with its failing requests.
        problem(MORE_LOGS, SHOP, 11, Says::Nothing),
        problem(MORE_LOGS, ORDERS, 11, Says::Nothing),
    ];
    assert_eq!(behind(&found)?, [None, None, Some(0), Some(0), Some(1)]);
    Ok(())
}
