//! What master admins are told over time: a subject that stops, stays so and
//! works again, look after look. The rules are the same for every subject, so
//! each rule is asked of all of [`SUBJECTS_TOLD`].

use super::*;
use crate::executors::finding_alerts::link_see_why;
use crate::executors::server_alert_subjects::gone::failing_things;
use crate::executors::server_sending_states::{
    extended_state_of, ServerChannelState, ServerExtendedSettings,
};
use crate::probe_behind::BEHIND_ON_MONITOR_CHECKS;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// When the readings below are from, as the helpers of [`super`] count.
const NOW: &str = "2026-12-16T12:00:00.000Z";

/// The server the messages name.
const SERVER: &str = "oneuptime.acme.io";

/// It stopped.
const DOWN: Option<ServerAlertCondition> = Some(ServerAlertCondition::Failing);

/// It works.
const UP: Option<ServerAlertCondition> = Some(ServerAlertCondition::Working);

/// It was read, and is neither: not tried yet, told elsewhere, or between two lines.
const NEITHER: Option<ServerAlertCondition> = None;

/// A channel of the server that stands so; a provider's words that name a recipient.
fn channel(stands: Option<ServerAlertCondition>) -> ServerChannelState {
    let remembered = match stands {
        Some(ServerAlertCondition::Failing) => json!({
            "failingSince": "2026-12-16T11:40:00.000Z",
            "lastFailure": "Recipient +15555550123 was refused (Twilio error 20003)",
        }),
        Some(ServerAlertCondition::Working) => {
            json!({"lastSucceededAt": "2026-12-16T11:40:00.000Z"})
        }
        None => json!({}),
    };
    state_of(None, Some(&remembered))
}

/// The server's readings with `subject` standing so, and nothing else read.
fn readings(
    subject: ServerAlertSubject,
    stands: Option<ServerAlertCondition>,
) -> TestResult<SubjectSignals> {
    let now = at(NOW)?;
    let is_down = stands == DOWN;
    let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
    match subject {
        ServerAlertSubject::Email => signals.sending.email = channel(stands),
        ServerAlertSubject::Sms => signals.sending.sms = channel(stands),
        ServerAlertSubject::Call => signals.sending.call = channel(stands),
        ServerAlertSubject::Push => signals.sending.push = channel(stands),
        ServerAlertSubject::WhatsApp | ServerAlertSubject::Telegram => {
            let extended = if subject == ServerAlertSubject::WhatsApp {
                ServerExtendedChannel::WhatsApp
            } else {
                ServerExtendedChannel::Telegram
            };
            let mut state = extended_state_of(extended, &ServerExtendedSettings::default(), None);
            state.state = channel(stands);
            signals.extended_channels = Some(vec![state]);
        }
        ServerAlertSubject::CustomChannels => {
            let remembered = match stands {
                Some(ServerAlertCondition::Failing) => {
                    json!({"failingSince": "2026-12-16T11:40:00.000Z", "failure": "http-status", "statusCode": 503})
                }
                Some(ServerAlertCondition::Working) => {
                    json!({"lastSucceededAt": "2026-12-16T11:40:00.000Z"})
                }
                None => json!({}),
            };
            signals.custom_channels = Some(vec![custom_channel("Company app", true, remembered)]);
        }
        ServerAlertSubject::SlackApp | ServerAlertSubject::MicrosoftTeamsApp => {
            let is_slack = subject == ServerAlertSubject::SlackApp;
            let problem = if is_slack {
                WorkspaceAppProblem::SigningSecretRefused
            } else {
                WorkspaceAppProblem::SecretExpired
            };
            let worked = Some("2026-12-14T10:00:00.000Z");
            let status = match stands {
                Some(ServerAlertCondition::Failing) => {
                    teams_status(WorkspaceAppState::Failing, &[problem], worked)
                }
                Some(ServerAlertCondition::Working) => {
                    teams_status(WorkspaceAppState::Working, &[], worked)
                }
                None => teams_status(WorkspaceAppState::Untested, &[], None),
            };
            if is_slack {
                signals.slack_app = Some(WorkspaceAppStatus {
                    app: WorkspaceApp::Slack,
                    ..status
                });
            } else {
                signals.microsoft_teams_app = Some(status);
            }
        }
        ServerAlertSubject::GlobalProbes => {
            signals.global_probes = Some(GlobalProbesCount {
                total: if stands == NEITHER { 0 } else { 2 },
                reporting: if stands == UP { 2 } else { 0 },
            });
        }
        ServerAlertSubject::GlobalProbesBehind => {
            // Neither: one behind, and no global probe known to report.
            signals.global_probes = stands.map(|_| GlobalProbesCount {
                total: 2,
                reporting: 2,
            });
            signals.global_probes_behind = Some(if stands == UP {
                Vec::new()
            } else {
                vec![behind(1, "eu", BEHIND_ON_MONITOR_CHECKS, 10, None)?]
            });
        }
        ServerAlertSubject::GlobalProbesDisconnected => {
            signals.global_probes_disconnected = Some(match stands {
                Some(ServerAlertCondition::Failing) => probes(&[(1, "eu", 10, 3, 1)], &[(2, "us")]),
                Some(ServerAlertCondition::Working) => probes(&[], &[(1, "eu"), (2, "us")]),
                // None reports: the subject of the global probes says that.
                None => probes(&[(1, "eu", 10, 3, 1), (2, "us", 10, 3, 1)], &[]),
            }?);
        }
        ServerAlertSubject::GlobalRunners => {
            // Neither: it never heartbeated, as nobody started it yet.
            let silent_minutes = stands.map(|_| if is_down { 30 } else { 1 });
            signals.global_runners = global_runners_outage(&[global_runner(
                1,
                Some("eu-west"),
                silent_minutes,
                is_down,
            )?]);
        }
        ServerAlertSubject::ProbeWorkRefused => {
            // Neither: in an episode it no longer refuses in.
            signals.probe_work_refusals = Some(ProbeWorkRefusals {
                replicas: if stands == UP {
                    Vec::new()
                } else {
                    vec![refusal("app-1", "2026-12-16T11:40:00.000Z", is_down, 3)?]
                },
                replicas_reporting: 2,
            });
        }
        ServerAlertSubject::BackgroundWork => {
            let workers = stands.map(|_| if is_down { 0 } else { 2 });
            signals.background_work =
                evaluate_background_work(&BACKGROUND_WORK_QUEUES.map(|queue| {
                    // Neither: no queue was read.
                    (queue.to_string(), workers, stands.map(|_| 0))
                }));
        }
        ServerAlertSubject::ValkeyPressure => {
            signals.valkey_pressure = stands.map(|_| ValkeyPressure {
                is_failing: is_down,
                reason: is_down.then(|| "memory is at 91% of its limit".to_string()),
                is_of_memory: is_down,
            });
        }
        ServerAlertSubject::PostgresConnections => {
            let used = match stands {
                Some(ServerAlertCondition::Failing) => 92,
                Some(ServerAlertCondition::Working) => 30,
                None => 85,
            };
            signals.postgres_connections = evaluate_postgres_connections(used, 100);
        }
        ServerAlertSubject::ClickhouseBackpressure => {
            signals.clickhouse_backpressure = stands.map(|_| is_down);
        }
        ServerAlertSubject::ClickhouseDisk => {
            let used = match stands {
                Some(ServerAlertCondition::Failing) => 93.7,
                Some(ServerAlertCondition::Working) => 40.0,
                None => 87.0,
            };
            signals.clickhouse_disk = evaluate_clickhouse_disk(&[disk("ch-1", used)], None);
        }
        ServerAlertSubject::Backups => {
            let mut facts = scripted(script_run(now - Duration::hours(3), !is_down));
            if stands == NEITHER {
                // One the server made itself failed, which is told by an email of its own.
                facts = scheduled_backup(now, 3, true, true, Some(now + Duration::hours(21)));
                if let Some(last) = facts.last_backup.as_mut() {
                    last.succeeded = false;
                }
            }
            signals.backups = backups_signal(&facts, now);
        }
        // Told finding by finding, never as a subject.
        ServerAlertSubject::HealthFindings => {}
    }
    Ok(signals)
}

/// ClickHouse's disk on `host`, this many percent full.
fn disk(host: &str, percent: f64) -> ClickhouseDiskReading {
    ClickhouseDiskReading {
        host: host.to_string(),
        disk_name: "default".to_string(),
        used_bytes: percent,
        total_bytes: 100.0,
        forecast: None,
    }
}

/// Every way master admins can be told, but an alert destination.
fn every_channel() -> ServerAlertSettings {
    ServerAlertSettings::of(
        Some("+15550100".to_string()),
        Some(true),
        Some("ops@example.com".to_string()),
        false,
        None,
    )
}

/// What is kept of `subject`, told as `told` this many minutes before [`NOW`]: that it fails,
/// with the things that do where it is made of several.
fn kept_as(
    subject: ServerAlertSubject,
    told: ServerAlertCondition,
    minutes_ago: i64,
) -> TestResult<SubjectStates> {
    let told_at = iso(at(NOW)? - Duration::minutes(minutes_ago));
    let is_failing = told == ServerAlertCondition::Failing;
    let named = failing_things(subject, &readings(subject, DOWN)?);
    let state = SubjectState {
        told,
        told_at: Some(told_at.clone()),
        tried_at: Some(told_at.clone()),
        about: named.filter(|_| is_failing),
        since: is_failing.then_some(told_at),
    };
    Ok(SubjectStates::from([(subject.name(), state)]))
}

/// The messages about `subject` when the job looks this many minutes after
/// [`NOW`] with it standing so at each look, and a channel takes every message.
fn told_over(
    subject: ServerAlertSubject,
    looks: impl IntoIterator<Item = (i64, Option<ServerAlertCondition>)>,
) -> TestResult<Vec<(i64, SubjectMessage)>> {
    let start = at(NOW)?;
    let mut state = SubjectStates::new();
    let mut told = Vec::new();
    for (minute, stands) in looks {
        let now = start + Duration::minutes(minute);
        let look = plan(&readings(subject, stands)?, &state, &every_channel(), now);
        state = look.state;
        for message in look.messages {
            state = after_sending(&state, &message, true, now);
            if message.subject == subject {
                told.push((minute, message));
            }
        }
    }
    Ok(told)
}

/// What a message says happened.
fn said(message: &SubjectMessage) -> &'static str {
    match (message.condition, message.is_reminder) {
        (ServerAlertCondition::Working, _) => "works again",
        (ServerAlertCondition::Failing, false) => "stopped",
        (ServerAlertCondition::Failing, true) => "stopped still",
    }
}

fn said_over(
    subject: ServerAlertSubject,
    looks: impl IntoIterator<Item = (i64, Option<ServerAlertCondition>)>,
) -> TestResult<Vec<(i64, &'static str)>> {
    Ok(told_over(subject, looks)?
        .iter()
        .map(|(minute, message)| (*minute, said(message)))
        .collect())
}

#[test]
fn every_subject_stands_where_its_readings_say() -> TestResult {
    for subject in SUBJECTS_TOLD {
        for stands in [DOWN, UP, NEITHER] {
            assert_eq!(
                condition(subject, &readings(subject, stands)?),
                stands,
                "{subject:?}"
            );
        }
        // Not read at all.
        let nothing_read = SubjectSignals::of_sending(ServerSendingStates::default());
        assert_eq!(condition(subject, &nothing_read), NEITHER, "{subject:?}");
    }
    // The findings are told one by one, never as a subject of their own.
    let findings = readings(ServerAlertSubject::HealthFindings, DOWN)?;
    assert_eq!(
        condition(ServerAlertSubject::HealthFindings, &findings),
        NEITHER
    );
    Ok(())
}

#[test]
fn a_subject_is_told_once_when_it_stops_and_once_when_it_works_again() -> TestResult {
    use ServerAlertChannel::{Email, MasterAdmins, Push, Sms};
    for subject in SUBJECTS_TOLD {
        let told = told_over(
            subject,
            [
                (-60, UP), // The first look only notes that it works.
                (-5, UP),
                (0, DOWN),
                (5, DOWN),
                (90, DOWN),
                (95, UP),
                (100, UP),
                // Stopped again within the hour of the last message: it waits.
                (105, DOWN),
                (154, DOWN),
                (155, DOWN),
                // That it works again never waits.
                (160, UP),
            ],
        )?;
        let what: Vec<(i64, &str)> = told
            .iter()
            .map(|(minute, message)| (*minute, said(message)))
            .collect();
        assert_eq!(
            what,
            [
                (0, "stopped"),
                (95, "works again"),
                (155, "stopped"),
                (160, "works again")
            ],
            "{subject:?}"
        );
        // Through every channel chosen, each master admin's own email last,
        // but never through what it is about.
        let channels = match subject {
            ServerAlertSubject::Email => vec![Push, Sms],
            ServerAlertSubject::Sms => vec![Push, Email, MasterAdmins],
            ServerAlertSubject::Push => vec![Sms, Email, MasterAdmins],
            _ => vec![Push, Sms, Email, MasterAdmins],
        };
        for (minute, message) in &told {
            assert_eq!(message.channels, channels, "{subject:?} at {minute}");
        }
    }
    Ok(())
}

#[test]
fn what_is_down_at_the_first_look_is_told_but_a_channel_only_noted() -> TestResult {
    for subject in SUBJECTS_TOLD {
        let is_only_noted = is_channel_subject(subject);
        // Noted, it is not reminded of either: nobody was told of it.
        let expected: &[(i64, &str)] = if is_only_noted {
            &[(1445, "works again")]
        } else {
            &[
                (0, "stopped"),
                (1440, "stopped still"),
                (1445, "works again"),
            ]
        };
        assert_eq!(
            said_over(subject, [(0, DOWN), (5, DOWN), (1440, DOWN), (1445, UP)])?,
            expected,
            "{subject:?}"
        );
    }
    let only_noted: Vec<ServerAlertSubject> = SUBJECTS_TOLD
        .into_iter()
        .filter(|subject| is_channel_subject(*subject))
        .collect();
    assert_eq!(
        only_noted,
        [
            ServerAlertSubject::Sms,
            ServerAlertSubject::Call,
            ServerAlertSubject::Push,
            ServerAlertSubject::WhatsApp,
            ServerAlertSubject::Telegram,
        ]
    );
    Ok(())
}

#[test]
fn what_is_neither_up_nor_down_says_nothing_and_what_was_told_stands() -> TestResult {
    let now = at(NOW)?;
    for subject in SUBJECTS_TOLD {
        for kept in [
            SubjectStates::new(),
            kept_as(subject, ServerAlertCondition::Working, 3000)?,
            kept_as(subject, ServerAlertCondition::Failing, 3000)?,
        ] {
            for signals in [
                readings(subject, NEITHER)?,
                SubjectSignals::of_sending(ServerSendingStates::default()),
            ] {
                assert_eq!(
                    plan(&signals, &kept, &every_channel(), now),
                    SubjectPlan {
                        messages: Vec::new(),
                        state: kept.clone(),
                        has_state_changed: false,
                    },
                    "{subject:?}"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn while_nothing_changes_nothing_is_told_nor_written() -> TestResult {
    let now = at(NOW)?;
    for subject in SUBJECTS_TOLD {
        for stands in [DOWN, UP] {
            let signals = readings(subject, stands)?;
            let first = plan(&signals, &SubjectStates::new(), &every_channel(), now);
            assert!(first.has_state_changed, "{subject:?}");
            let kept = first
                .messages
                .iter()
                .fold(first.state.clone(), |state, message| {
                    after_sending(&state, message, true, now)
                });
            for minutes in [5, 60, 1439] {
                let look = now + Duration::minutes(minutes);
                assert_eq!(
                    plan(&signals, &kept, &every_channel(), look),
                    SubjectPlan {
                        messages: Vec::new(),
                        state: kept.clone(),
                        has_state_changed: false,
                    },
                    "{subject:?} {stands:?} {minutes} minutes on"
                );
            }
        }
    }
    Ok(())
}

/// A replica that refuses, hands out and refuses again for three hours, or a
/// disk that moves between its lines: one thing that goes on, told once.
#[test]
fn what_comes_and_goes_between_the_lines_is_told_once() -> TestResult {
    for subject in SUBJECTS_TOLD {
        let looks = std::iter::once((-60, UP))
            .chain((0..=180).step_by(10).map(|minute| (minute, DOWN)))
            .chain((5..=205).step_by(10).map(|minute| (minute, NEITHER)))
            .chain([(210, UP), (215, UP)]);
        let mut looks: Vec<(i64, Option<ServerAlertCondition>)> = looks.collect();
        looks.sort_by_key(|(minute, _)| *minute);
        assert_eq!(
            said_over(subject, looks)?,
            [(0, "stopped"), (210, "works again")],
            "{subject:?}"
        );
        // Over before anyone looked: never told.
        let burst = [(0, UP), (5, NEITHER), (30, NEITHER), (35, UP)];
        assert!(said_over(subject, burst)?.is_empty(), "{subject:?}");
    }
    Ok(())
}

#[test]
fn what_stops_and_starts_every_five_minutes_is_told_twice_an_hour_at_most() -> TestResult {
    for subject in SUBJECTS_TOLD {
        let looks = std::iter::once((-60, UP)).chain(
            (0..=125)
                .step_by(5)
                .map(|minute| (minute, if minute % 10 == 0 { DOWN } else { UP })),
        );
        assert_eq!(
            said_over(subject, looks)?,
            [
                (0, "stopped"),
                (5, "works again"),
                (70, "stopped"),
                (75, "works again")
            ],
            "{subject:?}"
        );
    }
    Ok(())
}

#[test]
fn what_stays_down_is_told_again_each_day_since_it_was_first_told() -> TestResult {
    for subject in SUBJECTS_TOLD {
        let told = told_over(
            subject,
            [
                (-60, UP),
                (0, DOWN),
                (1439, DOWN),
                (1440, DOWN),
                (1500, DOWN),
                (2880, DOWN),
                (2885, UP),
            ],
        )?;
        let what: Vec<(i64, &str, Option<&str>)> = told
            .iter()
            .map(|(minute, message)| (*minute, said(message), message.since.as_deref()))
            .collect();
        assert_eq!(
            what,
            [
                (0, "stopped", None),
                (1440, "stopped still", Some(NOW)),
                (2880, "stopped still", Some(NOW)),
                (2885, "works again", None),
            ],
            "{subject:?}"
        );
    }
    Ok(())
}

#[test]
fn what_no_channel_can_carry_waits_for_one() -> TestResult {
    let now = at(NOW)?;
    for subject in SUBJECTS_TOLD {
        let signals = readings(subject, DOWN)?;
        let kept = kept_as(subject, ServerAlertCondition::Working, 3000)?;
        let nowhere = plan(&signals, &kept, &ServerAlertSettings::default(), now);
        assert!(nowhere.messages.is_empty(), "{subject:?}");
        // Not a try: it goes out on the first look a channel can carry it.
        assert_eq!(
            nowhere.state.get(subject.name()),
            kept.get(subject.name()),
            "{subject:?}"
        );
        let next = now + Duration::minutes(5);
        let told: Vec<&str> = plan(&signals, &nowhere.state, &every_channel(), next)
            .messages
            .iter()
            .filter(|message| message.subject == subject)
            .map(said)
            .collect();
        assert_eq!(told, ["stopped"], "{subject:?}");
    }
    Ok(())
}

#[test]
fn a_message_no_channel_took_is_tried_an_hour_later_and_what_was_told_stands() -> TestResult {
    let now = at(NOW)?;
    let subject = ServerAlertSubject::ClickhouseDisk;
    for (told, minutes_ago, stands, says) in [
        (ServerAlertCondition::Working, 3000, DOWN, "stopped"),
        (ServerAlertCondition::Failing, 120, UP, "works again"),
        (ServerAlertCondition::Failing, 1440, DOWN, "stopped still"),
    ] {
        let kept = kept_as(subject, told, minutes_ago)?;
        let signals = readings(subject, stands)?;
        let look_at = |state: &SubjectStates, minutes: i64| {
            let look = now + Duration::minutes(minutes);
            plan(&signals, state, &every_channel(), look).messages
        };
        let first = look_at(&kept, 0);
        assert_eq!(first.iter().map(said).collect::<Vec<_>>(), [says]);

        let tried = after_sending(&kept, &first[0], false, now);
        let expected = kept.get(subject.name()).map(|state| SubjectState {
            tried_at: Some(iso(now)),
            ..state.clone()
        });
        assert_eq!(tried.get(subject.name()).cloned(), expected, "{says}");

        assert!(look_at(&tried, 5).is_empty(), "{says}");
        assert!(look_at(&tried, 59).is_empty(), "{says}");
        assert_eq!(look_at(&tried, 60), first, "{says}");
    }
    Ok(())
}

#[test]
fn a_message_is_due_an_hour_after_the_last_but_the_first_all_clear_at_once() -> TestResult {
    use ServerAlertCondition::{Failing, Working};
    let now = at(NOW)?;
    let hour = Duration::hours(1);
    let second = Duration::seconds(1);
    let minutes = Duration::minutes;
    for (told, told_ago, tried_ago, stands, is_due) in [
        (
            Working,
            Some(hour - second),
            Some(hour - second),
            Failing,
            false,
        ),
        (Working, Some(hour), Some(hour), Failing, true),
        // The first all-clear after it was told that it stopped.
        (Failing, Some(second), Some(second), Working, true),
        (Failing, Some(second), None, Working, true),
        // An all-clear that no channel took waits as any other message.
        (
            Failing,
            Some(minutes(90)),
            Some(hour - second),
            Working,
            false,
        ),
        (Failing, Some(minutes(90)), Some(hour), Working, true),
        // What was deleted while it failed was told to the destinations alone, after
        // the last try: it holds nothing back.
        (Working, Some(minutes(5)), Some(hour), Failing, true),
        (
            Working,
            Some(minutes(5)),
            Some(hour - second),
            Failing,
            false,
        ),
        // Only noted at the first look, and nobody was told: due, unless tried.
        (Failing, None, None, Working, true),
        (Failing, None, Some(minutes(10)), Working, false),
        (
            Failing,
            Some(minutes(10)),
            Some(minutes(10)),
            Failing,
            false,
        ),
    ] {
        let ago = |ago: Option<Duration>| ago.map(|ago| iso(now - ago));
        let state = SubjectState {
            told,
            told_at: ago(told_ago),
            tried_at: ago(tried_ago),
            about: None,
            since: None,
        };
        assert_eq!(
            is_message_due(&state, stands, now),
            is_due,
            "{state:?} {stands:?}"
        );
    }

    let day = Duration::hours(24);
    for (told, told_ago, stands, is_due) in [
        (Failing, Some(day - second), Failing, false),
        (Failing, Some(day), Failing, true),
        // Never of what works again, works still, or was only noted.
        (Failing, Some(day * 3), Working, false),
        (Working, Some(day * 3), Failing, false),
        (Working, Some(day * 3), Working, false),
        (Failing, None, Failing, false),
    ] {
        let state = SubjectState {
            told,
            told_at: told_ago.map(|ago| iso(now - ago)),
            tried_at: None,
            about: None,
            since: None,
        };
        assert_eq!(
            is_reminder_due(&state, stands, now),
            is_due,
            "{state:?} {stands:?}"
        );
    }
    Ok(())
}

#[test]
fn a_state_kept_before_reminders_counts_from_when_it_was_told() -> TestResult {
    let subject = ServerAlertSubject::Email;
    let mut kept = kept_as(subject, ServerAlertCondition::Failing, 26 * 60)?;
    if let Some(state) = kept.get_mut(subject.name()) {
        state.since = None;
    }
    let now = at(NOW)?;
    let signals = readings(subject, DOWN)?;
    let messages = plan(&signals, &kept, &every_channel(), now).messages;
    assert_eq!(
        messages.iter().map(said).collect::<Vec<_>>(),
        ["stopped still"]
    );
    assert_eq!(
        messages[0].since.as_deref(),
        Some("2026-12-15T10:00:00.000Z")
    );
    // For how long, in the title and in the body that an SMS carries alone.
    assert_eq!(
        text(&messages[0], SERVER, &signals, now),
        (
            "Still, after 26 hours: Email from oneuptime.acme.io stopped working".to_string(),
            "Still, after 26 hours: Email from oneuptime.acme.io stopped working: nobody gets email from it until it is fixed. See why in the Admin Dashboard, under Settings > Emails.".to_string()
        )
    );
    // Told again, it is kept since then.
    let told = after_sending(&kept, &messages[0], true, now);
    assert_eq!(
        told.get(subject.name())
            .and_then(|state| state.since.as_deref()),
        Some("2026-12-15T10:00:00.000Z")
    );
    Ok(())
}

#[test]
fn what_is_kept_is_read_strictly() {
    // What cannot be read is as if nothing was told.
    for stored in [
        json!(null),
        json!([]),
        json!("email"),
        json!({"email": {"told": "maybe"}, "globalProbes": 3, "push": null}),
    ] {
        assert!(read_subject_states(Some(&stored)).is_empty(), "{stored}");
    }
    assert!(read_subject_states(None).is_empty());

    let read = read_subject_states(Some(&json!({
        // Since only a time counts, and only while it is told failing.
        "email": {"told": "failing", "toldAt": "yesterday", "triedAt": 3, "since": "not a time"},
        "sms": {"told": "working", "toldAt": "2026-12-16T11:00:00.000Z", "since": "2026-12-16T10:00:00.000Z"},
        // Of the ones named, those that are ids.
        "globalProbesDisconnected": {"told": "failing", "about": ["a", 3, null, "b"]},
    })));
    let state = |told, told_at: Option<&str>, about: Option<Vec<String>>| SubjectState {
        told,
        told_at: told_at.map(str::to_string),
        tried_at: None,
        about,
        since: None,
    };
    assert_eq!(
        read,
        SubjectStates::from([
            ("email", state(ServerAlertCondition::Failing, None, None)),
            (
                "sms",
                state(
                    ServerAlertCondition::Working,
                    Some("2026-12-16T11:00:00.000Z"),
                    None
                )
            ),
            (
                "globalProbesDisconnected",
                state(
                    ServerAlertCondition::Failing,
                    None,
                    Some(vec!["a".to_string(), "b".to_string()])
                )
            ),
        ])
    );
}

/// Every message, as it is sent: with OneUptime Health's address in it.
#[test]
fn every_message_names_the_server_says_where_to_look_and_fits_two_sms() -> TestResult {
    let now = at(NOW)?;
    let health_url = format!("https://{SERVER}/admin/health");
    for subject in SUBJECTS_TOLD {
        for (before, stands) in [(UP, DOWN), (DOWN, UP)] {
            let signals = readings(subject, stands)?;
            let told = told_over(subject, [(-60, before), (0, stands)])?;
            let (_, message) = told.last().ok_or("told")?;
            let (title, body) = text(message, SERVER, &signals, now);
            let sent = link_see_why(&body, Some(&health_url));
            assert!(title.contains(SERVER), "{title}");
            assert_eq!(
                stands == DOWN,
                body.contains("in the Admin Dashboard"),
                "{body}"
            );
            assert!(sent.chars().count() <= 306, "{sent}");
            // A provider's words can name a recipient; a clock time is right
            // for one reader and wrong for the next.
            assert!(
                !body.contains("Recipient") && !body.contains("5550123"),
                "{body}"
            );
            let has_clock_time = body.as_bytes().windows(4).any(|part| {
                part[1] == b':' && [part[0], part[2], part[3]].iter().all(u8::is_ascii_digit)
            });
            assert!(!has_clock_time, "{body}");
        }
    }
    Ok(())
}

#[test]
fn a_channel_that_stopped_says_what_does_not_arrive_for_how_long_and_where_it_is_set_up(
) -> TestResult {
    let now = at(NOW)?;
    for (subject, expected) in [
        (
            ServerAlertSubject::Sms,
            "SMS from oneuptime.acme.io has been failing for 20 minutes, so on-call pages by SMS do not reach anyone. Twilio error 20003: Twilio did not accept the account's credentials. See why in the Admin Dashboard, under Settings > Call and SMS.",
        ),
        (
            ServerAlertSubject::Call,
            "Phone calls from oneuptime.acme.io have been failing for 20 minutes, so on-call pages by phone call do not reach anyone. Twilio error 20003: Twilio did not accept the account's credentials. See why in the Admin Dashboard, under Settings > Call and SMS.",
        ),
        (
            ServerAlertSubject::Push,
            "Push notifications from oneuptime.acme.io have been failing for 20 minutes, so on-call pages by push do not reach anyone's phone. See why in the Admin Dashboard, under Settings > Push Notifications.",
        ),
        (
            ServerAlertSubject::WhatsApp,
            "WhatsApp messages from oneuptime.acme.io have been failing for 20 minutes, so notifications by WhatsApp do not reach anyone. See why in the Admin Dashboard, under Settings > WhatsApp.",
        ),
        (
            ServerAlertSubject::Telegram,
            "Telegram messages from oneuptime.acme.io have been failing for 20 minutes, so notifications by Telegram do not reach anyone. See why in the Admin Dashboard, under Settings > Telegram.",
        ),
    ] {
        let signals = readings(subject, DOWN)?;
        assert_eq!(
            channel_text(subject, true, SERVER, channel_state(subject, &signals), now).1,
            expected
        );
    }
    // With no time and no code kept it says that it fails, not for how long.
    assert_eq!(
        channel_text(ServerAlertSubject::Call, true, SERVER, None, now).1,
        "Phone calls from oneuptime.acme.io are failing, so on-call pages by phone call do not reach anyone. See why in the Admin Dashboard, under Settings > Call and SMS."
    );
    Ok(())
}

#[test]
fn postgres_connections_are_judged_unrounded_at_both_ends_of_their_lines() {
    for (used, max, expected) in [
        (900, 1000, DOWN),
        (899, 1000, NEITHER),
        // 89.6 percent is not 90, though it is said as 90.
        (896, 1000, NEITHER),
        (800, 1000, NEITHER),
        (799, 1000, UP),
        (0, 100, UP),
        // A limit that was not read.
        (10, 0, NEITHER),
        (10, -1, NEITHER),
    ] {
        let judged = evaluate_postgres_connections(used, max);
        assert_eq!(
            judged.map(|signal| condition_of(signal.is_failing)),
            expected,
            "{used} of {max}"
        );
    }
}

#[test]
fn clickhouse_s_fullest_disk_is_judged_at_both_ends_of_its_lines() {
    for (percent, threshold, expected) in [
        (100.0, None, DOWN),
        (90.0, None, DOWN),
        (89.9, None, NEITHER),
        (85.0, None, NEITHER),
        (84.9, None, UP),
        (0.0, None, UP),
        // A threshold above 90 percent moves the line; one below does not.
        (95.0, Some(95.0), DOWN),
        (94.9, Some(95.0), NEITHER),
        (90.0, Some(95.0), NEITHER),
        (89.9, Some(95.0), UP),
        (90.0, Some(50.0), DOWN),
        (89.9, Some(50.0), NEITHER),
        // One that is no percentage counts as none.
        (90.0, Some(0.0), DOWN),
        (90.0, Some(101.0), DOWN),
    ] {
        let judged =
            evaluate_clickhouse_disk(&[disk("ch-1", percent)], threshold.map(near_limit_from));
        assert_eq!(
            judged.map(|signal| condition_of(signal.is_failing)),
            expected,
            "{percent} with {threshold:?}"
        );
    }
    let fullest = evaluate_clickhouse_disk(
        &[disk("ch-1", 40.0), disk("ch-2", 93.0), disk("ch-3", 60.0)],
        None,
    );
    assert_eq!(
        fullest.map(|signal| (signal.host, signal.percent)),
        Some(("ch-2".to_string(), 93.0))
    );
    // No disk that can be judged: nothing to say.
    let unread = ClickhouseDiskReading {
        total_bytes: 0.0,
        ..disk("ch-1", 5.0)
    };
    assert_eq!(evaluate_clickhouse_disk(&[unread], None), None);
    assert_eq!(evaluate_clickhouse_disk(&[], None), None);
}

#[test]
fn background_work_is_late_or_without_a_server_and_says_what_waits() {
    let queue =
        |name: &str, workers: Option<u64>, late: Option<u64>| (name.to_string(), workers, late);
    let judged = |queues: &[(String, Option<u64>, Option<u64>)]| {
        evaluate_background_work(queues)
            .map(|signal| background_work_text(signal.is_failing, "s", Some(&signal)).1)
    };
    let runs =
        "A server takes jobs from every queue of s again, and its scheduled jobs run on time.";
    let see = "See OneUptime Health in the Admin Dashboard.";
    for (queues, says) in [
        // Nothing was read.
        (vec![], None),
        (vec![queue("WorkerCritical", None, None)], None),
        (vec![queue("WorkerCritical", Some(1), Some(0))], Some(runs.to_string())),
        // Where the workers could not be counted, none is said to be missing.
        (vec![queue("WorkerCritical", None, Some(0))], Some(runs.to_string())),
        (
            vec![queue("WorkerCritical", None, Some(6)), queue("Worker", None, Some(2))],
            Some(format!("6 scheduled jobs of the WorkerCritical queue are more than five minutes late. {see}")),
        ),
        (
            vec![queue("Worker", Some(0), Some(3)), queue("WorkerNotifications", Some(0), Some(0))],
            Some(format!("No server takes jobs from WorkerNotifications, Worker, so subscriber notifications wait. {see}")),
        ),
        (
            vec![queue("Worker", Some(0), Some(3)), queue("WorkerCritical", Some(2), Some(9))],
            Some(format!("No server takes jobs from Worker, so their jobs wait. {see}")),
        ),
    ] {
        assert_eq!(judged(&queues), says, "{queues:?}");
    }
}

#[test]
fn a_replica_refuses_one_probe_or_several_and_one_that_stopped_refusing_is_not_named() -> TestResult
{
    let now = at(NOW)?;
    let refusals = ProbeWorkRefusals {
        replicas: vec![
            refusal("stopped", "2026-12-16T09:00:00.000Z", false, 400)?,
            refusal("app-2", "2026-12-16T11:55:00.000Z", true, 1)?,
        ],
        replicas_reporting: 3,
    };
    assert_eq!(
        probe_work_refused_text(true, SERVER, Some(&refusals), now).1,
        "App replica app-2 of oneuptime.acme.io has answered most probe requests for work busy for 5 minutes, refusing 1 probe their work: their monitors are checked late, or not at all. See OneUptime Health in the Admin Dashboard."
    );
    Ok(())
}

/// The global probes eu (1), us (2) and ap (3): those of `stopped` silent,
/// those of `deleted` gone, the rest reporting.
fn three_probes(stopped: &[u128], deleted: &[u128]) -> TestResult<SubjectSignals> {
    let mut silent = Vec::new();
    let mut reporting = Vec::new();
    for (id, name) in [(1, "eu"), (2, "us"), (3, "ap")] {
        if deleted.contains(&id) {
            continue;
        }
        if stopped.contains(&id) {
            silent.push((id, name, 6, 15, 12));
        } else {
            reporting.push((id, name));
        }
    }
    let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
    signals.global_probes_disconnected = Some(probes(&silent, &reporting)?);
    Ok(signals)
}

/// A look at the three global probes: when, those silent, and those deleted.
type ProbesLook<'a> = (i64, &'a [u128], &'a [u128]);

/// A message about them: when, what it says, and whom it names.
type ProbesTold = (i64, &'static str, Vec<String>);

/// What is said of a global probe that stops, by name, over these looks; and
/// what is kept in the end.
fn probes_told_over(looks: &[ProbesLook<'_>]) -> TestResult<(Vec<ProbesTold>, SubjectState)> {
    let subject = ServerAlertSubject::GlobalProbesDisconnected;
    let start = at(NOW)?;
    let mut state = SubjectStates::new();
    let mut told = Vec::new();
    for (minute, stopped, deleted) in looks {
        let now = start + Duration::minutes(*minute);
        let look = plan(
            &three_probes(stopped, deleted)?,
            &state,
            &every_channel(),
            now,
        );
        state = look.state;
        for message in look.messages {
            state = after_sending(&state, &message, true, now);
            told.push((
                *minute,
                said(&message),
                message.about.clone().unwrap_or_default(),
            ));
        }
    }
    let kept = state.remove(subject.name()).ok_or("kept")?;
    Ok((told, kept))
}

#[test]
fn each_global_probe_that_stops_is_named_once_while_it_is_silent() -> TestResult {
    const NONE: &[u128] = &[];
    let noted: ProbesLook<'_> = (-60, NONE, NONE);
    let since = Some(NOW.to_string());
    let stopped = "stopped";
    let still = "stopped still";
    let back = "works again";

    // Silent at the first look, and for the hours after it: told once.
    let (told, kept) = probes_told_over(&[(0, &[2], NONE), (90, &[2], NONE)])?;
    assert_eq!(told, [(0, stopped, ids(&[2]))]);
    assert_eq!((kept.about, kept.since), (Some(ids(&[2])), since.clone()));

    // One that is back while another is silent is named again when it stops again.
    let (told, kept) = probes_told_over(&[
        noted,
        (0, &[2, 3], NONE),
        (30, &[3], NONE),
        (90, &[2, 3], NONE),
        (95, NONE, NONE),
    ])?;
    assert_eq!(
        told,
        [
            (0, stopped, ids(&[2, 3])),
            (90, stopped, ids(&[2])),
            (95, back, ids(&[3, 2])),
        ]
    );
    assert_eq!(kept.told, ServerAlertCondition::Working);
    assert_eq!((kept.about, kept.since), (None, None));

    // A day on, those still silent are named again, since they were first told.
    let (told, kept) = probes_told_over(&[
        noted,
        (0, &[2, 3], NONE),
        (1440, &[2], NONE),
        (1500, &[2], NONE),
        (2880, &[2], NONE),
    ])?;
    assert_eq!(
        told,
        [
            (0, stopped, ids(&[2, 3])),
            (1440, still, ids(&[2])),
            (2880, still, ids(&[2])),
        ]
    );
    assert_eq!((kept.about, kept.since), (Some(ids(&[2])), since.clone()));

    // Another that stops a day on is a change, not a reminder.
    let (told, kept) = probes_told_over(&[noted, (0, &[2], NONE), (1440, &[2, 3], NONE)])?;
    assert_eq!(told, [(0, stopped, ids(&[2])), (1440, stopped, ids(&[3]))]);
    assert_eq!((kept.about, kept.since), (Some(ids(&[2, 3])), since));

    // All silent: the subject of the global probes says that, and this stands.
    let (told, kept) = probes_told_over(&[noted, (0, &[2], NONE), (90, &[1, 2, 3], NONE)])?;
    assert_eq!(told, [(0, stopped, ids(&[2]))]);
    assert_eq!(kept.told, ServerAlertCondition::Failing);
    assert_eq!(kept.about, Some(ids(&[2])));

    // Deleted while silent: over without a word, and the next one is told.
    let (told, _) =
        probes_told_over(&[noted, (0, &[2], NONE), (90, NONE, &[2]), (95, &[3], &[2])])?;
    assert_eq!(told, [(0, stopped, ids(&[2])), (95, stopped, ids(&[3]))]);
    Ok(())
}

#[test]
fn a_try_no_channel_took_keeps_the_probes_named_before() -> TestResult {
    let subject = ServerAlertSubject::GlobalProbesDisconnected;
    let kept = kept_as(subject, ServerAlertCondition::Failing, 120)?;
    let now = at(NOW)?;
    let look = plan(&three_probes(&[1, 3], &[])?, &kept, &every_channel(), now);
    assert_eq!(look.messages.len(), 1);
    assert_eq!(look.messages[0].about, Some(ids(&[3])));
    let tried = after_sending(&look.state, &look.messages[0], false, now);
    assert_eq!(
        tried.get(subject.name()).cloned(),
        kept.get(subject.name()).map(|state| SubjectState {
            tried_at: Some(iso(now)),
            ..state.clone()
        })
    );
    Ok(())
}
