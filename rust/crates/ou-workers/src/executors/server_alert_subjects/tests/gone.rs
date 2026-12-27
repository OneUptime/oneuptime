//! What was deleted or switched off while it failed.

use super::*;
use crate::executors::server_alert_destinations::{outage_event_key, DestinationReach};
use crate::executors::server_alert_subjects::gone::is_gone;
use crate::executors::server_sending_states::ServerExtendedChannelState;

const TOLD_AT: &str = "2026-12-16T10:00:00.000Z";

/// The signals of a server, all it does not set read as nothing.
fn signals(set: impl FnOnce(&mut SubjectSignals)) -> SubjectSignals {
    let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
    set(&mut signals);
    signals
}

/// Told to fail at ten, about these.
fn told_failing(subject: ServerAlertSubject, about: Option<Vec<String>>) -> SubjectStates {
    let told = SubjectState {
        told: ServerAlertCondition::Failing,
        told_at: Some(TOLD_AT.to_string()),
        tried_at: Some(TOLD_AT.to_string()),
        about,
        since: Some(TOLD_AT.to_string()),
    };
    SubjectStates::from([(subject.name(), told)])
}

/// Outage notifications by push, and to destinations: `elsewhere` or on this server.
fn telling(elsewhere: usize, on_this_server: usize) -> ServerAlertSettings {
    let reach = DestinationReach {
        elsewhere,
        on_this_server,
    };
    ServerAlertSettings::of(None, Some(true), None, false, Some(reach))
}

/// A subject whose things were deleted or switched off, those that were named, and what the
/// destinations are told of it.
type Gone = (
    ServerAlertSubject,
    SubjectSignals,
    Option<Vec<String>>,
    [&'static str; 2],
);

fn channels_and_apps_gone() -> Vec<Gone> {
    let off = || state_of(Some("Not set up."), None);
    let app_off = |app| WorkspaceAppStatus {
        app,
        ..teams_status(WorkspaceAppState::NotSetUp, &[], Some(TOLD_AT))
    };
    let extended = |channel| {
        signals(|signals| {
            signals.extended_channels = Some(vec![ServerExtendedChannelState {
                channel,
                state: off(),
                is_credentials_refused: false,
                credentials_checked_at: None,
            }]);
        })
    };
    vec![
        (
            ServerAlertSubject::Email,
            signals(|signals| signals.sending.email = off()),
            None,
            [
                "Email from s is no longer set up",
                "Email from s is no longer set up.",
            ],
        ),
        (
            ServerAlertSubject::Sms,
            signals(|signals| signals.sending.sms = off()),
            None,
            [
                "SMS from s is no longer set up",
                "SMS from s is no longer set up.",
            ],
        ),
        (
            ServerAlertSubject::Call,
            signals(|signals| signals.sending.call = off()),
            None,
            [
                "Phone calls from s are no longer set up",
                "Phone calls from s are no longer set up.",
            ],
        ),
        (
            ServerAlertSubject::Push,
            signals(|signals| signals.sending.push = off()),
            None,
            [
                "Push notifications from s are no longer set up",
                "Push notifications from s are no longer set up.",
            ],
        ),
        (
            ServerAlertSubject::WhatsApp,
            extended(ServerExtendedChannel::WhatsApp),
            None,
            [
                "WhatsApp messages from s are no longer set up",
                "WhatsApp messages from s are no longer set up.",
            ],
        ),
        (
            ServerAlertSubject::Telegram,
            extended(ServerExtendedChannel::Telegram),
            None,
            [
                "Telegram messages from s are no longer set up",
                "Telegram messages from s are no longer set up.",
            ],
        ),
        (
            ServerAlertSubject::SlackApp,
            signals(|signals| signals.slack_app = Some(app_off(WorkspaceApp::Slack))),
            None,
            [
                "The Slack app of s is no longer set up",
                "The Slack app of s is no longer set up.",
            ],
        ),
        (
            ServerAlertSubject::MicrosoftTeamsApp,
            signals(|signals| {
                signals.microsoft_teams_app = Some(app_off(WorkspaceApp::MicrosoftTeams));
            }),
            None,
            [
                "The Microsoft Teams app of s is no longer set up",
                "The Microsoft Teams app of s is no longer set up.",
            ],
        ),
    ]
}

fn custom_channels_gone() -> Vec<Gone> {
    let delivers = || json!({"lastSucceededAt": TOLD_AT});
    vec![
        (
            ServerAlertSubject::CustomChannels,
            signals(|signals| signals.absent = vec![ServerAlertSubject::CustomChannels]),
            Some(vec!["Company app".to_string()]),
            [
                "Custom channels are not active on s any more",
                "Custom channels are not active on s any more: no page goes through them.",
            ],
        ),
        // Another one that delivers does not make it work again.
        (
            ServerAlertSubject::CustomChannels,
            signals(|signals| {
                signals.custom_channels = Some(vec![custom_channel("Pager", true, delivers())]);
            }),
            Some(vec!["Company app".to_string()]),
            [
                "The custom channel of s that stopped delivering pages is no longer in use",
                "It was turned off or deleted. No other custom channel fails.",
            ],
        ),
        (
            ServerAlertSubject::CustomChannels,
            signals(|signals| signals.custom_channels = Some(Vec::new())),
            Some(vec!["Company app".to_string(), "Pager".to_string()]),
            [
                "The custom channels of s that stopped delivering pages are no longer in use",
                "They were turned off or deleted. No other custom channel fails.",
            ],
        ),
    ]
}

fn probes_and_runners_gone() -> Result<Vec<Gone>, chrono::ParseError> {
    let count = GlobalProbesCount {
        total: 1,
        reporting: 1,
    };
    let us_reports = probes(&[], &[(2, "us")])?;
    let runners = global_runners_outage(&[global_runner(2, Some("us"), Some(1), false)?]);
    let behind = signals(|signals| {
        signals.global_probes = Some(count);
        signals.global_probes_behind = Some(Vec::new());
        signals.global_probes_disconnected = Some(us_reports.clone());
    });
    let stopped = signals(|signals| signals.global_probes_disconnected = Some(us_reports));
    let offline = signals(|signals| signals.global_runners = runners);
    Ok(vec![
        (
            ServerAlertSubject::GlobalProbes,
            signals(|signals| signals.absent = vec![ServerAlertSubject::GlobalProbes]),
            None,
            [
                "s has no global probe any more",
                "The global probes of s were deleted. A monitor that only they checked is not checked any more.",
            ],
        ),
        (
            ServerAlertSubject::GlobalProbesBehind,
            behind.clone(),
            Some(ids(&[1])),
            [
                "The global probe of s that was behind does not report any more",
                "It was stopped, or deleted. No other global probe is behind.",
            ],
        ),
        (
            ServerAlertSubject::GlobalProbesBehind,
            behind,
            Some(ids(&[1, 3])),
            [
                "The global probes of s that were behind do not report any more",
                "They were stopped, or deleted. No other global probe is behind.",
            ],
        ),
        (
            ServerAlertSubject::GlobalProbesDisconnected,
            stopped.clone(),
            Some(ids(&[1])),
            [
                "The global probe of s that stopped reporting is no longer in use",
                "It was deleted, or it has not reported for a month and no monitor uses it. No other global probe has stopped.",
            ],
        ),
        (
            ServerAlertSubject::GlobalProbesDisconnected,
            stopped,
            Some(ids(&[1, 3])),
            [
                "The global probes of s that stopped reporting are no longer in use",
                "They were deleted, or they have not reported for a month and no monitor uses them. No other global probe has stopped.",
            ],
        ),
        (
            ServerAlertSubject::GlobalRunners,
            offline.clone(),
            Some(ids(&[1])),
            [
                "The global Runner of s that was offline is no longer in use",
                "It was deleted, or the products whose work it runs were switched off. No other global Runner is offline.",
            ],
        ),
        (
            ServerAlertSubject::GlobalRunners,
            offline,
            Some(ids(&[1, 3])),
            [
                "The global Runners of s that were offline are no longer in use",
                "They were deleted, or the products whose work they run were switched off. No other global Runner is offline.",
            ],
        ),
    ])
}

fn stores_gone(now: DateTime<Utc>) -> Vec<Gone> {
    vec![
        (
            ServerAlertSubject::ValkeyPressure,
            signals(|signals| signals.absent = vec![ServerAlertSubject::ValkeyPressure]),
            None,
            ["s does not use Valkey any more", "s does not use Valkey any more."],
        ),
        (
            ServerAlertSubject::ClickhouseDisk,
            signals(|signals| signals.absent = vec![ServerAlertSubject::ClickhouseDisk]),
            None,
            [
                "OneUptime no longer watches ClickHouse's disk on s",
                "OneUptime no longer watches ClickHouse's disk on s: its capacity notification was turned off in the Admin Dashboard.",
            ],
        ),
        (
            ServerAlertSubject::Backups,
            signals(|signals| signals.backups = backups_signal(&BackupFacts::default(), now)),
            None,
            [
                "Backups of s are no longer set up",
                "Backups of s are no longer set up: OneUptime knows of no backup of it.",
            ],
        ),
    ]
}

#[test]
fn what_was_deleted_or_switched_off_is_over_at_the_destinations_alone() -> TestResult {
    let now = at("2026-12-16T10:05:00.000Z")?;
    let all = [
        channels_and_apps_gone(),
        custom_channels_gone(),
        probes_and_runners_gone()?,
        stores_gone(now),
    ];
    for (subject, signals, about, [title, sentence]) in all.into_iter().flatten() {
        let stored = told_failing(subject, about.clone());
        let next = plan(&signals, &stored, &telling(1, 0), now);
        let [message] = next.messages.as_slice() else {
            return Err(format!("{subject:?}: {:?}", next.messages).into());
        };
        // Nobody else is told: not that it works again, which it does not.
        assert_eq!(message.channels, [ServerAlertChannel::Destinations]);
        assert_eq!(message.condition, ServerAlertCondition::Working);
        assert!(message.is_gone, "{subject:?}");
        assert_eq!(
            text(message, "s", &signals, now),
            (title.to_string(), sentence.to_string())
        );
        let told = after_sending(&next.state, message, true, now);
        let over = SubjectState {
            told: ServerAlertCondition::Working,
            told_at: Some(iso(now)),
            tried_at: Some(TOLD_AT.to_string()),
            about: None,
            since: None,
        };
        assert_eq!(told.get(subject.name()), Some(&over), "{subject:?}");
        // Said once.
        let after = plan(&signals, &told, &telling(1, 0), now + Duration::hours(2));
        assert!(after.messages.is_empty(), "{:?}", after.messages);

        // One that no destination took fails on, to be told an hour later.
        let tried = after_sending(&next.state, message, false, now);
        assert_eq!(
            tried.get(subject.name()).map(|told| told.told),
            Some(ServerAlertCondition::Failing)
        );
        let soon = plan(&signals, &tried, &telling(1, 0), now + Duration::minutes(5));
        assert!(soon.messages.is_empty(), "{:?}", soon.messages);
        let later = plan(&signals, &tried, &telling(1, 0), now + Duration::hours(1));
        assert_eq!(later.messages, next.messages);
    }
    Ok(())
}

/// Where no destination hears of the subject there is nothing to close, and nothing is sent.
#[test]
fn what_was_deleted_is_over_without_a_word_where_no_destination_hears_of_it() -> TestResult {
    let now = at("2026-12-16T10:05:00.000Z")?;
    let subject = ServerAlertSubject::CustomChannels;
    for settings in [
        ServerAlertSettings::of(None, Some(true), None, false, None),
        // A project on this server would page through what fails, so it is never told of it.
        telling(0, 1),
    ] {
        for (_, signals, about, _) in custom_channels_gone() {
            let next = plan(&signals, &told_failing(subject, about), &settings, now);
            assert!(next.messages.is_empty(), "{:?}", next.messages);
            assert!(next.has_state_changed);
            let told = next.state.get(subject.name()).ok_or("kept")?;
            assert_eq!(told.told, ServerAlertCondition::Working);
            assert_eq!(told.told_at, None);
        }
    }
    Ok(())
}

/// Master admins hear at most once an hour of a subject. A deletion they are not told of does not
/// count.
#[test]
fn a_deletion_holds_back_nothing_that_fails_after_it() -> TestResult {
    let subject = ServerAlertSubject::GlobalProbesDisconnected;
    let signals_of = |disconnected: &[(u128, &str, i64, u64, u64)]| {
        let facts = probes(disconnected, &[(2, "us")])?;
        let read = signals(|signals| signals.global_probes_disconnected = Some(facts));
        Ok::<_, chrono::ParseError>(read)
    };
    let deleted_at = at("2026-12-16T10:50:00.000Z")?;
    let stored = told_failing(subject, Some(ids(&[1])));
    let next = plan(&signals_of(&[])?, &stored, &telling(1, 0), deleted_at);
    let state = after_sending(&next.state, &next.messages[0], true, deleted_at);

    let another = signals_of(&[(3, "ap", 5, 0, 0)])?;
    for (minutes, is_told) in [(5, false), (10, true)] {
        let now = deleted_at + Duration::minutes(minutes);
        let messages = plan(&another, &state, &telling(1, 0), now).messages;
        assert_eq!(messages.len(), usize::from(is_told), "{minutes}");
        for message in messages {
            assert_eq!(message.condition, ServerAlertCondition::Failing);
            assert_eq!(message.about, Some(ids(&[3])));
        }
    }
    Ok(())
}

/// What was not read is not over, and neither is one that is there still.
#[test]
fn what_is_there_or_could_not_be_read_is_not_over() -> TestResult {
    let now = at("2026-12-16T12:00:00.000Z")?;
    let unread = signals(|_| ());
    for subject in SUBJECTS_TOLD {
        let stored = told_failing(subject, Some(ids(&[1])));
        let next = plan(&unread, &stored, &telling(1, 0), now);
        assert!(next.messages.is_empty(), "{subject:?}");
        assert_eq!(next.state, stored);
    }

    let named = ids(&[1, 3]);
    let subject = ServerAlertSubject::GlobalProbesDisconnected;
    let is_over = |facts: GlobalProbesDisconnected| {
        let read = signals(|signals| signals.global_probes_disconnected = Some(facts));
        is_gone(subject, Some(named.as_slice()), &read)
    };
    // One of them is stopped still, or is back; or another one stopped.
    assert!(!is_over(probes(&[(3, "ap", 5, 0, 0)], &[(2, "us")])?));
    assert!(!is_over(probes(&[], &[(2, "us"), (3, "ap")])?));
    assert!(!is_over(probes(&[(4, "sa", 5, 0, 0)], &[(2, "us")])?));
    // None reports: `globalProbes` says so, and which stopped before is not looked at.
    assert!(!is_over(probes(&[(4, "sa", 5, 0, 0)], &[])?));
    assert!(is_over(probes(&[], &[(2, "us")])?));
    // The last ones were deleted.
    assert!(is_over(probes(&[], &[])?));
    Ok(())
}

/// What a destination has open though nobody was told that it fails.
#[test]
fn what_a_destination_has_open_is_over_once_its_subject_works_or_is_gone() -> TestResult {
    let subject = ServerAlertSubject::GlobalProbesDisconnected;
    let key = outage_event_key(subject);
    let nobody_told = SubjectStates::new();
    let stopped = probes(&[(1, "eu", 5, 0, 0)], &[(2, "us")])?;
    let read = |facts: Option<GlobalProbesDisconnected>| {
        signals(|signals| signals.global_probes_disconnected = facts)
    };
    let works = read(Some(probes(&[], &[(1, "eu"), (2, "us")])?));
    assert!(is_outage_over(&key, &nobody_told, &works));
    assert!(is_outage_over(
        &key,
        &nobody_told,
        &read(Some(probes(&[], &[])?))
    ));
    assert!(!is_outage_over(&key, &nobody_told, &read(Some(stopped))));
    assert!(!is_outage_over(&key, &nobody_told, &read(None)));
    // Told to fail: its own message closes it.
    let told = told_failing(subject, Some(ids(&[1])));
    assert!(!is_outage_over(&key, &told, &works));
    // Not an outage this version knows.
    assert!(!is_outage_over("outage:another", &nobody_told, &works));
    assert!(!is_outage_over("queue-backlog", &nobody_told, &works));
    Ok(())
}
