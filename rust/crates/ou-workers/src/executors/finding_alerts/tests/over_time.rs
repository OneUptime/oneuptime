//! What master admins are told of OneUptime Health's findings over time: one
//! message when a finding opens, one a day while it stays and one when it
//! clears, from the periods its record keeps.

use super::*;

const NOW: &str = "2026-12-16T10:00:00.000Z";

/// A finding OneUptime Health lists by one row.
const KEY: &str = "migration-failed";

/// What was told of [`KEY`]: open since `opened`, told and tried then.
fn told(
    told: ServerAlertCondition,
    opened: DateTime<Utc>,
    told_at: Option<DateTime<Utc>>,
    tried_at: Option<DateTime<Utc>>,
) -> FindingAlertState {
    FindingAlertState::from([(
        KEY.to_string(),
        FindingAlertFindingState {
            told,
            opened_at: iso(opened),
            since: iso(opened),
            told_at: told_at.map(iso),
            tried_at: tried_at.map(iso),
        },
    )])
}

fn changes(plan: &FindingAlertPlan) -> Vec<FindingAlertChange> {
    plan.messages.iter().map(|message| message.change).collect()
}

#[test]
fn only_what_is_to_fix_now_and_no_subject_tells_is_told() -> TestResult {
    use InstallationHealthLevel::{Fix, Warn};
    let now = at(NOW)?;
    let open = |level, last_level, kind: &str, key: &str| HistoryPeriod {
        kind: kind.to_string(),
        level,
        last_level,
        ..period(key, now - Duration::hours(1), now, None, 12)
    };
    let nothing_told = FindingAlertState::new();
    let is_told = |period: HistoryPeriod| {
        let plan = plan_after(&[period], &nothing_told, now);
        assert!(!plan.has_state_changed);
        !plan.messages.is_empty()
    };
    assert!(is_told(open(Fix, Fix, KEY, KEY)));
    assert!(!is_told(open(Warn, Warn, KEY, KEY)));
    // To fix at its worst, a warning now.
    assert!(!is_told(open(Fix, Warn, KEY, KEY)));
    // The steps of the server setup checklist.
    for key in ["setup-email", "setup-backups"] {
        assert!(!is_told(open(Fix, Fix, key, key)), "{key}");
    }
    // What a subject of its own tells, once for the server or for each thing.
    for kind in FINDING_KINDS_TOLD_ELSEWHERE {
        for key in [kind.to_string(), format!("{kind}-1")] {
            assert!(!is_told(open(Fix, Fix, kind, &key)), "{key}");
        }
    }
    Ok(())
}

#[test]
fn a_finding_no_channel_can_carry_waits_for_one() -> TestResult {
    let now = at(NOW)?;
    let periods = [period(KEY, now - Duration::hours(1), now, None, 12)];
    let nothing_told = FindingAlertState::new();
    assert_eq!(
        plan(&periods, &nothing_told, &[], now),
        FindingAlertPlan {
            messages: Vec::new(),
            state: FindingAlertState::new(),
            has_state_changed: false,
        }
    );
    assert_eq!(
        changes(&plan_after(&periods, &nothing_told, now)),
        [FindingAlertChange::Opened]
    );
    Ok(())
}

#[test]
fn an_open_finding_is_told_again_a_day_after_it_was_told_while_it_is_to_fix() -> TestResult {
    let now = at(NOW)?;
    let opened = now - Duration::days(3);
    let day = Duration::hours(24);
    let second = Duration::seconds(1);
    let hour = Duration::hours(1);
    for (told_ago, tried_ago, last_level, is_told) in [
        (
            day - second,
            day - second,
            InstallationHealthLevel::Fix,
            false,
        ),
        (day, day, InstallationHealthLevel::Fix, true),
        // One no channel took waits for the hour, as any message.
        (
            day + hour,
            hour - second,
            InstallationHealthLevel::Fix,
            false,
        ),
        (day + hour, hour, InstallationHealthLevel::Fix, true),
        // A warning now: not to fix any more, and not cleared either.
        (day, day, InstallationHealthLevel::Warn, false),
    ] {
        let state = told(
            ServerAlertCondition::Failing,
            opened,
            Some(now - told_ago),
            Some(now - tried_ago),
        );
        let open = HistoryPeriod {
            last_level,
            ..period(KEY, opened, now, None, 800)
        };
        let expected: &[FindingAlertChange] = if is_told {
            &[FindingAlertChange::StillOpen]
        } else {
            &[]
        };
        let plan = plan_after(&[open], &state, now);
        assert_eq!(
            changes(&plan),
            expected,
            "told {told_ago} ago, {last_level:?}"
        );
        assert_eq!(plan.state, state);
    }
    Ok(())
}

#[test]
fn that_a_finding_cleared_is_told_on_the_next_look_and_tried_again_an_hour_later() -> TestResult {
    let now = at(NOW)?;
    let opened = now - Duration::minutes(40);
    let closed = now - Duration::minutes(2);
    let cleared = [period(KEY, opened, closed, Some(closed), 8)];
    // Told five minutes ago that it needs fixing: it does not wait an hour.
    let told_at = now - Duration::minutes(5);
    let state = told(
        ServerAlertCondition::Failing,
        opened,
        Some(told_at),
        Some(told_at),
    );
    let first = plan_after(&cleared, &state, now);
    assert_eq!(changes(&first), [FindingAlertChange::Cleared]);

    // No channel took it: what was told stands, and it is tried an hour on.
    let tried = after_sending(&first.state, &first.messages[0], false, now);
    assert_eq!(
        tried,
        told(
            ServerAlertCondition::Failing,
            opened,
            Some(told_at),
            Some(now)
        )
    );
    for (minutes, is_told) in [(5, false), (59, false), (60, true)] {
        let look = now + Duration::minutes(minutes);
        assert_eq!(
            !plan_after(&cleared, &tried, look).messages.is_empty(),
            is_told,
            "{minutes} minutes on"
        );
    }
    Ok(())
}

/// It cleared and came back before anyone was told: still the one told of,
/// since when it was first told.
#[test]
fn a_finding_that_comes_back_before_its_all_clear_is_one_finding() -> TestResult {
    let now = at(NOW)?;
    let first_opened = now - Duration::minutes(40);
    let told_at = now - Duration::minutes(30);
    let closed = now - Duration::minutes(15);
    let opened_again = now - Duration::minutes(5);
    let state = told(
        ServerAlertCondition::Failing,
        first_opened,
        Some(told_at),
        Some(told_at),
    );
    let periods = [
        period(KEY, opened_again, now, None, 2),
        period(KEY, first_opened, closed, Some(closed), 5),
    ];
    let plan = plan_after(&periods, &state, now);
    assert!(plan.messages.is_empty());
    assert!(plan.has_state_changed);
    let kept = plan.state.get(KEY).ok_or("kept")?;
    assert_eq!(kept.opened_at, iso(opened_again));
    assert_eq!(kept.since, iso(first_opened));
    assert_eq!(kept.told_at, Some(iso(told_at)));
    Ok(())
}

/// Something to watch for two weeks that then breaks: its reminder and its all-clear count from
/// when it broke. A period of before that was kept counts from when it opened.
#[test]
fn how_long_it_lasted_counts_from_when_it_needed_fixing() -> TestResult {
    let broke = at(NOW)?;
    let opened = broke - Duration::days(14);
    for (fix_since, day_on, lasted) in [
        (Some(broke), "for 24 hours: ", "It lasted 25 hours."),
        (None, "for 15 days: ", "It lasted 15 days."),
    ] {
        let seen = |now: DateTime<Utc>, closed_at: Option<DateTime<Utc>>| {
            let period = period(KEY, opened, now, closed_at, 4000);
            [HistoryPeriod {
                fix_since,
                ..period
            }]
        };
        let told = plan_after(&seen(broke, None), &FindingAlertState::new(), broke);
        assert_eq!(changes(&told), [FindingAlertChange::Opened]);
        let state = after_sending(&told.state, &told.messages[0], true, broke);

        let next_day = broke + Duration::hours(24);
        let reminder = plan_after(&seen(next_day, None), &state, next_day);
        assert_eq!(changes(&reminder), [FindingAlertChange::StillOpen]);
        let (_, body) = text(&reminder.messages[0], "s", next_day);
        assert!(body.contains(day_on), "{body}");
        let state = after_sending(&reminder.state, &reminder.messages[0], true, next_day);

        let closed_at = broke + Duration::hours(25);
        let now = closed_at + Duration::minutes(5);
        let over = plan_after(&seen(closed_at, Some(closed_at)), &state, now);
        assert_eq!(changes(&over), [FindingAlertChange::Cleared]);
        let (_, body) = text(&over.messages[0], "s", now);
        assert!(body.ends_with(lasted), "{body}");
    }
    Ok(())
}

#[test]
fn a_finding_told_cleared_that_opens_again_waits_for_the_hour() -> TestResult {
    let now = at(NOW)?;
    let told_at = now - Duration::minutes(30);
    let state = told(
        ServerAlertCondition::Working,
        now - Duration::hours(5),
        Some(told_at),
        Some(told_at),
    );
    for (minutes, is_told) in [(0, false), (29, false), (30, true)] {
        let look = now + Duration::minutes(minutes);
        let open = [period(KEY, now - Duration::minutes(10), look, None, 4)];
        assert_eq!(
            !plan_after(&open, &state, look).messages.is_empty(),
            is_told,
            "{minutes} minutes on"
        );
    }
    Ok(())
}

#[test]
fn what_was_told_is_forgotten_a_week_after_or_when_nothing_is_known_of_it() -> TestResult {
    let now = at(NOW)?;
    let week = Duration::days(7);
    let forgotten = |state: &FindingAlertState| {
        let plan = plan_after(&[], state, now);
        assert!(plan.messages.is_empty());
        assert_eq!(plan.has_state_changed, plan.state.is_empty());
        plan.state.is_empty()
    };
    let opened = now - Duration::days(9);
    let at_time = |ago: Duration| Some(now - ago);
    // Told that it cleared, or only tried.
    for (told_at, tried_at, is_forgotten) in [
        (at_time(week), at_time(week), false),
        (
            at_time(week + Duration::seconds(1)),
            at_time(week + Duration::seconds(1)),
            true,
        ),
        (None, at_time(week), false),
        (None, at_time(week + Duration::seconds(1)), true),
    ] {
        let state = told(ServerAlertCondition::Working, opened, told_at, tried_at);
        assert_eq!(forgotten(&state), is_forgotten, "{state:?}");
    }
    // Told that it needs fixing, and its period is read no more: untold.
    let failing = told(
        ServerAlertCondition::Failing,
        opened,
        at_time(Duration::hours(2)),
        at_time(Duration::hours(2)),
    );
    assert!(forgotten(&failing));
    Ok(())
}

/// A finding that opens and clears six hours later, looked at every five
/// minutes for a day: one message when it opens, one when it clears.
#[test]
fn a_finding_that_opens_and_clears_is_told_twice_in_a_day_of_looks() -> TestResult {
    let start = at(NOW)?;
    let minutes = |minute: i64| start + Duration::minutes(minute);
    let opened = minutes(-5);
    let cleared = 6 * 60;
    for key in [
        "migration-failed",
        "tls-certificate-expiry",
        "clickhouse",
        "invalid-environment-config",
    ] {
        let mut state = FindingAlertState::new();
        let mut told = Vec::new();
        for minute in (0..=24 * 60).step_by(5) {
            let now = minutes(minute);
            let last_seen = minutes(minute.min(cleared - 5));
            let checks = (last_seen - opened).num_minutes() / 5 + 1;
            let closed_at = (minute >= cleared).then(|| minutes(cleared));
            let record = [period(key, opened, last_seen, closed_at, checks)];
            let look = plan_after(&record, &state, now);
            state = look.state;
            for message in look.messages {
                state = after_sending(&state, &message, true, now);
                told.push((minute, message.change));
            }
        }
        assert_eq!(
            told,
            [
                (0, FindingAlertChange::Opened),
                (cleared, FindingAlertChange::Cleared)
            ],
            "{key}"
        );
    }
    Ok(())
}
