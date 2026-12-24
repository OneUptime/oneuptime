//! What was told to fail and is not there any more: it was deleted, or switched off.
//!
//! It is over, but it does not work again. So the alert destinations close what they have open
//! about it, in words that say what happened, and nobody else hears of it: whoever deleted it
//! knows.

use super::planning::*;
use super::signals::*;
use super::*;
use crate::executors::server_alert_destinations::outage_event_key;
use crate::executors::server_sending_states::ServerSendingState;
use ou_notifications::workspace_app_health::{WorkspaceApp, WorkspaceAppState, WorkspaceAppStatus};

/// The things a subject is made of where it is more than one, by ID.
struct Things {
    /// Those that fail now.
    failing: Vec<String>,
    /// Those that are there, whether they fail or not.
    there: Vec<String>,
}

fn texts(ids: impl Iterator<Item = Uuid>) -> Vec<String> {
    ids.map(|id| id.to_string()).collect()
}

/// None for a subject that is one thing, and for one that nothing can be said of now.
fn things_of(subject: ServerAlertSubject, signals: &SubjectSignals) -> Option<Things> {
    match subject {
        ServerAlertSubject::CustomChannels => {
            let channels = signals.custom_channels.as_deref()?;
            let failing = failing_custom_channels(channels);
            Some(Things {
                failing: failing.iter().map(|channel| channel.id.clone()).collect(),
                there: channels.iter().map(|channel| channel.id.clone()).collect(),
            })
        }
        ServerAlertSubject::GlobalRunners => {
            let runners = signals.global_runners.as_ref()?;
            Some(Things {
                failing: texts(runners.offline.iter().map(|runner| runner.id)),
                there: texts(runners.ran.iter().copied()),
            })
        }
        // One that stopped reporting is not behind any more: `globalProbesDisconnected` tells of it.
        ServerAlertSubject::GlobalProbesBehind => {
            let behind = signals.global_probes_behind.as_ref()?;
            let probes = signals.global_probes_disconnected.as_ref()?;
            Some(Things {
                failing: texts(behind.iter().map(|probe| probe.id)),
                there: texts(probes.reporting.iter().map(|probe| probe.id)),
            })
        }
        ServerAlertSubject::GlobalProbesDisconnected => {
            let probes = signals.global_probes_disconnected.as_ref()?;
            // While none reports, `globalProbes` says so, and this subject waits.
            if probes.reporting.is_empty() && !probes.disconnected.is_empty() {
                return None;
            }
            let stopped = stopped_global_probes(probes);
            let reporting = probes.reporting.iter().map(|probe| probe.id);
            let disconnected = probes.disconnected.iter().map(|probe| probe.id);
            Some(Things {
                failing: texts(stopped.iter().map(|probe| probe.id)),
                there: texts(reporting.chain(disconnected)),
            })
        }
        _ => None,
    }
}

/// Those a message that the subject fails is about, where it is made of several things.
pub(super) fn failing_things(
    subject: ServerAlertSubject,
    signals: &SubjectSignals,
) -> Option<Vec<String>> {
    things_of(subject, signals).map(|things| things.failing)
}

/// Whether a subject that was told to fail is not there any more. `named` are the things the
/// messages about it named, where it is made of several.
pub(super) fn is_gone(
    subject: ServerAlertSubject,
    named: Option<&[String]>,
    signals: &SubjectSignals,
) -> bool {
    if signals.absent.contains(&subject) {
        return true;
    }
    if let Some(things) = things_of(subject, signals) {
        if !things.failing.is_empty() {
            return false;
        }
        let named = named.unwrap_or_default();
        // Older versions did not keep which ones failed: gone when none is left to speak of.
        if named.is_empty() {
            return condition(subject, signals).is_none();
        }
        return !named.iter().any(|id| things.there.contains(id));
    }
    if let Some(channel) = channel_state(subject, signals) {
        return channel.state == ServerSendingState::NotSetUp;
    }
    let is_app_gone = |app: Option<&WorkspaceAppStatus>| {
        app.is_some_and(|app| app.state == WorkspaceAppState::NotSetUp)
    };
    match subject {
        ServerAlertSubject::SlackApp => is_app_gone(signals.slack_app.as_ref()),
        ServerAlertSubject::MicrosoftTeamsApp => is_app_gone(signals.microsoft_teams_app.as_ref()),
        ServerAlertSubject::Backups => signals
            .backups
            .as_ref()
            .is_some_and(|backups| !backups.is_set_up),
        _ => false,
    }
}

/// The state of a subject that is gone when no destination hears of it: over, and not told so. When
/// it was last told to fail is kept, so what fails next is told an hour after that at the earliest.
pub(super) fn over_without_a_word(told: SubjectState) -> SubjectState {
    SubjectState {
        told: ServerAlertCondition::Working,
        told_at: None,
        tried_at: told.tried_at.or(told.told_at),
        about: None,
        since: None,
    }
}

/// Whether what a destination has open under `key` is over: its subject works or is gone, and
/// nobody was told that it fails since. An outage this version knows nothing of is left open.
pub fn is_outage_over(key: &str, states: &SubjectStates, signals: &SubjectSignals) -> bool {
    let Some(subject) = SUBJECTS_TOLD
        .into_iter()
        .find(|subject| outage_event_key(*subject) == key)
    else {
        return false;
    };
    let is_told_failing = states
        .get(subject.name())
        .is_some_and(|told| told.told == ServerAlertCondition::Failing);
    !is_told_failing
        && (condition(subject, signals) == Some(ServerAlertCondition::Working)
            || is_gone(subject, None, signals))
}

/// What the destinations are told of a subject that is gone, a title and a sentence. `count` is how
/// many things were named, where the subject is made of several; the names of those deleted are not
/// known any more.
pub(super) fn gone_text(
    subject: ServerAlertSubject,
    count: usize,
    server: &str,
    signals: &SubjectSignals,
) -> (String, String) {
    let is_one = count == 1;
    let not_set_up = |what: String, is_plural: bool| {
        let is = if is_plural { "are" } else { "is" };
        let title = format!("{what} {is} no longer set up");
        (title.clone(), format!("{title}."))
    };
    let app = |app: WorkspaceApp| not_set_up(format!("The {} app of {server}", app.title()), false);
    match subject {
        ServerAlertSubject::Email => not_set_up(format!("Email from {server}"), false),
        ServerAlertSubject::Sms => not_set_up(format!("SMS from {server}"), false),
        ServerAlertSubject::Call => not_set_up(format!("Phone calls from {server}"), true),
        ServerAlertSubject::Push => not_set_up(format!("Push notifications from {server}"), true),
        ServerAlertSubject::WhatsApp => {
            not_set_up(format!("WhatsApp messages from {server}"), true)
        }
        ServerAlertSubject::Telegram => {
            not_set_up(format!("Telegram messages from {server}"), true)
        }
        ServerAlertSubject::SlackApp => app(WorkspaceApp::Slack),
        ServerAlertSubject::MicrosoftTeamsApp => app(WorkspaceApp::MicrosoftTeams),
        ServerAlertSubject::Backups => {
            let (title, _) = not_set_up(format!("Backups of {server}"), true);
            let body = format!("{title}: OneUptime knows of no backup of it.");
            (title, body)
        }
        ServerAlertSubject::CustomChannels if signals.absent.contains(&subject) => (
            format!("Custom channels are not active on {server} any more"),
            format!("Custom channels are not active on {server} any more: no page goes through them."),
        ),
        ServerAlertSubject::CustomChannels => (
            if is_one {
                format!("The custom channel of {server} that stopped delivering pages is no longer in use")
            } else {
                format!("The custom channels of {server} that stopped delivering pages are no longer in use")
            },
            format!(
                "{} turned off or deleted. No other custom channel fails.",
                if is_one { "It was" } else { "They were" }
            ),
        ),
        ServerAlertSubject::GlobalProbes => (
            format!("{server} has no global probe any more"),
            format!("The global probes of {server} were deleted. A monitor that only they checked is not checked any more."),
        ),
        ServerAlertSubject::GlobalProbesBehind => (
            if is_one {
                format!("The global probe of {server} that was behind does not report any more")
            } else {
                format!("The global probes of {server} that were behind do not report any more")
            },
            format!(
                "{} stopped, or deleted. No other global probe is behind.",
                if is_one { "It was" } else { "They were" }
            ),
        ),
        ServerAlertSubject::GlobalProbesDisconnected => (
            if is_one {
                format!("The global probe of {server} that stopped reporting is no longer in use")
            } else {
                format!("The global probes of {server} that stopped reporting are no longer in use")
            },
            if is_one {
                "It was deleted, or it has not reported for a month and no monitor uses it. No other global probe has stopped.".to_string()
            } else {
                "They were deleted, or they have not reported for a month and no monitor uses them. No other global probe has stopped.".to_string()
            },
        ),
        ServerAlertSubject::GlobalRunners => (
            if is_one {
                format!("The global Runner of {server} that was offline is no longer in use")
            } else {
                format!("The global Runners of {server} that were offline are no longer in use")
            },
            if is_one {
                "It was deleted, or the products whose work it runs were switched off. No other global Runner is offline.".to_string()
            } else {
                "They were deleted, or the products whose work they run were switched off. No other global Runner is offline.".to_string()
            },
        ),
        ServerAlertSubject::ValkeyPressure => (
            format!("{server} does not use Valkey any more"),
            format!("{server} does not use Valkey any more."),
        ),
        ServerAlertSubject::ClickhouseDisk => (
            format!("OneUptime no longer watches ClickHouse's disk on {server}"),
            format!("OneUptime no longer watches ClickHouse's disk on {server}: its capacity notification was turned off in the Admin Dashboard."),
        ),
        _ => (
            format!("What failed on {server} is not there any more"),
            format!("What failed on {server} is not there any more."),
        ),
    }
}
