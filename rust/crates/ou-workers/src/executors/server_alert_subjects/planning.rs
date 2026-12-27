//! Server alert condition evaluation and notification scheduling.

use super::gone::*;
use super::signals::*;
use super::wording::*;
use super::*;
use crate::executors::finding_alerts::{
    ServerAlertChannel, ServerAlertCondition, ServerAlertSettings, ServerAlertSubject,
};
use crate::executors::server_sending_states::{
    ServerChannelState, ServerExtendedChannel, ServerSendingState,
};
use chrono::{DateTime, Utc};
use ou_admin::custom_channels::CustomChannelFact;

// ============================================================================
// What to tell
// ============================================================================

pub(super) fn is_channel_subject(subject: ServerAlertSubject) -> bool {
    matches!(
        subject,
        ServerAlertSubject::Sms
            | ServerAlertSubject::Call
            | ServerAlertSubject::Push
            | ServerAlertSubject::WhatsApp
            | ServerAlertSubject::Telegram
    )
}

/// Where a channel subject stands (`ServerChannelAlerts.getStatus`): the
/// server's own email, SMS, calls and push, or its WhatsApp and Telegram as
/// read from their own statuses; none when it was not read.
pub(super) fn channel_state(
    subject: ServerAlertSubject,
    signals: &SubjectSignals,
) -> Option<&ServerChannelState> {
    let extended = |channel: ServerExtendedChannel| {
        signals
            .extended_channels
            .as_ref()?
            .iter()
            .find(|state| state.channel == channel)
            .map(|state| &state.state)
    };
    let sending = &signals.sending;
    match subject {
        ServerAlertSubject::Email => Some(&sending.email),
        ServerAlertSubject::Sms => Some(&sending.sms),
        ServerAlertSubject::Call => Some(&sending.call),
        ServerAlertSubject::Push => Some(&sending.push),
        ServerAlertSubject::WhatsApp => extended(ServerExtendedChannel::WhatsApp),
        ServerAlertSubject::Telegram => extended(ServerExtendedChannel::Telegram),
        _ => None,
    }
}

/// The custom channels that are on and failing, those that page everyone
/// first (`CustomChannelHealthUtil.getFailing`).
pub(super) fn failing_custom_channels(channels: &[CustomChannelFact]) -> Vec<&CustomChannelFact> {
    channels
        .iter()
        .filter(|channel| channel.is_failing() && channel.pages_everyone)
        .chain(
            channels
                .iter()
                .filter(|channel| channel.is_failing() && !channel.pages_everyone),
        )
        .collect()
}

/// Failing while a custom channel that is on fails, working once none does
/// and one has delivered, nothing to say otherwise
/// (`CustomChannelAlerts.isFailing`).
pub(super) fn custom_channels_condition(
    channels: &[CustomChannelFact],
) -> Option<ServerAlertCondition> {
    if channels.iter().any(CustomChannelFact::is_failing) {
        return Some(ServerAlertCondition::Failing);
    }
    channels
        .iter()
        .any(|channel| channel.last_delivered_at.is_some())
        .then_some(ServerAlertCondition::Working)
}

pub(super) fn condition_of(is_failing: bool) -> ServerAlertCondition {
    if is_failing {
        ServerAlertCondition::Failing
    } else {
        ServerAlertCondition::Working
    }
}

/// Where a subject stands now, or nothing to say of it (`getCondition`):
/// a channel neither working nor failing, a server with no global probes,
/// or a reading that was not made.
pub fn condition(
    subject: ServerAlertSubject,
    signals: &SubjectSignals,
) -> Option<ServerAlertCondition> {
    match subject {
        ServerAlertSubject::Email
        | ServerAlertSubject::Sms
        | ServerAlertSubject::Call
        | ServerAlertSubject::Push
        | ServerAlertSubject::WhatsApp
        | ServerAlertSubject::Telegram => match channel_state(subject, signals)?.state {
            ServerSendingState::Failing => Some(ServerAlertCondition::Failing),
            ServerSendingState::Working => Some(ServerAlertCondition::Working),
            _ => None,
        },
        ServerAlertSubject::CustomChannels => {
            custom_channels_condition(signals.custom_channels.as_deref()?)
        }
        ServerAlertSubject::SlackApp => {
            workspace_app_is_failing(signals.slack_app.as_ref()?).map(condition_of)
        }
        // Failing while a replica still refuses; nothing to say while one is
        // in an episode it no longer refuses in (`ProbeWorkRefused`).
        ServerAlertSubject::ProbeWorkRefused => {
            let refusals = signals.probe_work_refusals.as_ref()?;
            if refusals.is_refusing_now() {
                Some(ServerAlertCondition::Failing)
            } else if refusals.is_refusing() {
                None
            } else {
                Some(ServerAlertCondition::Working)
            }
        }
        ServerAlertSubject::MicrosoftTeamsApp => {
            workspace_app_is_failing(signals.microsoft_teams_app.as_ref()?).map(condition_of)
        }
        ServerAlertSubject::GlobalProbes => {
            let probes = signals.global_probes?;
            if probes.total <= 0 {
                return None;
            }
            Some(condition_of(probes.reporting <= 0))
        }
        ServerAlertSubject::GlobalProbesBehind => {
            // No global probe, or none reporting: there is nothing behind to say.
            let probes = signals.global_probes?;
            if probes.total <= 0 || probes.reporting <= 0 {
                return None;
            }
            let behind = signals.global_probes_behind.as_ref()?;
            Some(condition_of(!behind.is_empty()))
        }
        ServerAlertSubject::GlobalProbesDisconnected => {
            let facts = signals.global_probes_disconnected.as_ref()?;
            if facts.reporting.is_empty() {
                return None;
            }
            Some(condition_of(!stopped_global_probes(facts).is_empty()))
        }
        ServerAlertSubject::GlobalRunners => signals
            .global_runners
            .as_ref()
            .map(|outage| condition_of(outage.is_failing())),
        ServerAlertSubject::BackgroundWork => signals
            .background_work
            .as_ref()
            .map(|signal| condition_of(signal.is_failing)),
        ServerAlertSubject::ValkeyPressure => signals
            .valkey_pressure
            .as_ref()
            .map(|signal| condition_of(signal.is_failing)),
        ServerAlertSubject::PostgresConnections => signals
            .postgres_connections
            .map(|signal| condition_of(signal.is_failing)),
        ServerAlertSubject::ClickhouseBackpressure => {
            signals.clickhouse_backpressure.map(condition_of)
        }
        ServerAlertSubject::ClickhouseDisk => signals
            .clickhouse_disk
            .as_ref()
            .map(|signal| condition_of(signal.is_failing)),
        ServerAlertSubject::Backups => signals
            .backups
            .as_ref()
            .filter(|signal| signal.is_set_up)
            .map(|signal| condition_of(signal.is_failing)),
        _ => None,
    }
}

/// One message about a subject (`ServerAlertMessage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubjectMessage {
    /// What it is about.
    pub subject: ServerAlertSubject,
    /// Where it stands.
    pub condition: ServerAlertCondition,
    /// The channels it goes out through, in order.
    pub channels: Vec<ServerAlertChannel>,
    /// It fails still, a day after master admins were told.
    pub is_reminder: bool,
    /// Since when master admins were first told it fails (a reminder's).
    pub since: Option<String>,
    /// Of a subject made of several things, those it is about: the ones that
    /// fail, or the global probes that report again (`about`).
    pub about: Option<Vec<String>>,
    /// It is over because it was deleted or switched off, not because it works again.
    pub is_gone: bool,
}

/// What to tell, and the state with any first look noted (`ServerAlertPlan`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubjectPlan {
    /// The messages to send.
    pub messages: Vec<SubjectMessage>,
    /// What is kept, first looks noted.
    pub state: SubjectStates,
    /// It changed: written.
    pub has_state_changed: bool,
}

/// What the first look at a subject notes (`getFirstLook`): where it stands,
/// but one that fails already is noted working, so it is told once - but
/// the server's own SMS, calls and push, which it only notes.
pub fn first_look(subject: ServerAlertSubject, condition: ServerAlertCondition) -> SubjectState {
    let is_told_now = condition == ServerAlertCondition::Failing && !is_channel_subject(subject);
    SubjectState {
        told: if is_told_now {
            ServerAlertCondition::Working
        } else {
            condition
        },
        told_at: None,
        tried_at: None,
        about: None,
        since: None,
    }
}

/// Whether an hour has gone by since it was last tried, or told where no try was kept (`isDue`).
/// One that is over because it was deleted or switched off was told later than it was tried: only
/// the alert destinations heard of that, so it holds nothing back that master admins are to hear.
pub fn is_due(told: &SubjectState, now: DateTime<Utc>) -> bool {
    let last = parse(told.tried_at.as_deref()).or_else(|| parse(told.told_at.as_deref()));
    last.is_none_or(|last| now - last >= SERVER_ALERT_MIN_INTERVAL)
}

/// The all-clear of a subject master admins were told stopped, not yet
/// tried since (`isFirstAllClear`).
pub(super) fn is_first_all_clear(told: &SubjectState, condition: ServerAlertCondition) -> bool {
    if condition != ServerAlertCondition::Working || told.told != ServerAlertCondition::Failing {
        return false;
    }
    let Some(told_at) = parse(told.told_at.as_deref()) else {
        return false;
    };
    parse(told.tried_at.as_deref()).is_none_or(|tried_at| tried_at <= told_at)
}

/// Whether a message that the subject is `condition` can go out now
/// (`isMessageDue`): the first all-clear at once, anything else an hour
/// after it was last told or tried.
pub fn is_message_due(
    told: &SubjectState,
    condition: ServerAlertCondition,
    now: DateTime<Utc>,
) -> bool {
    is_first_all_clear(told, condition) || is_due(told, now)
}

/// Whether a subject told failing, and failing still, is told again
/// (`isReminderDue`): a day after it was last told.
pub fn is_reminder_due(
    told: &SubjectState,
    condition: ServerAlertCondition,
    now: DateTime<Utc>,
) -> bool {
    if condition != ServerAlertCondition::Failing || told.told != ServerAlertCondition::Failing {
        return false;
    }
    parse(told.told_at.as_deref()).is_some_and(|told_at| now - told_at >= SERVER_ALERT_REMINDER)
}

/// What to tell of each subject told here now (`ServerAlertsUtil.plan`).
pub fn plan(
    signals: &SubjectSignals,
    stored: &SubjectStates,
    settings: &ServerAlertSettings,
    now: DateTime<Utc>,
) -> SubjectPlan {
    let mut state = stored.clone();
    let mut messages = Vec::new();
    let mut has_state_changed = false;
    for subject in SUBJECTS_TOLD {
        let gone = state.get(subject.name()).cloned().filter(|told| {
            told.told == ServerAlertCondition::Failing
                && is_gone(subject, told.about.as_deref(), signals)
        });
        if let Some(told) = gone {
            let is_told_there = told.told_at.is_some()
                && settings
                    .channels_for(subject, &signals.sending)
                    .contains(&ServerAlertChannel::Destinations);
            if !is_told_there {
                state.insert(subject.name(), over_without_a_word(told));
                has_state_changed = true;
            } else if is_message_due(&told, ServerAlertCondition::Working, now) {
                messages.push(SubjectMessage {
                    subject,
                    condition: ServerAlertCondition::Working,
                    channels: vec![ServerAlertChannel::Destinations],
                    is_reminder: false,
                    since: None,
                    about: told.about,
                    is_gone: true,
                });
            }
            continue;
        }
        let Some(condition) = condition(subject, signals) else {
            continue;
        };
        let told = match state.get(subject.name()) {
            Some(told) => told.clone(),
            None => {
                let noted = first_look(subject, condition);
                state.insert(subject.name(), noted.clone());
                has_state_changed = true;
                noted
            }
        };
        // A thing told of one by one (#12953): a global probe that stopped
        // since the last message is a change too, and those named that are
        // gone since are kept no more.
        let notice = notice_of(subject, &told, signals);
        let tells = notice.as_ref().is_some_and(|notice| notice.tell.is_some());
        // Failing still, a day after it was told: told once more, unless a
        // global probe stopped since, which is a change, or a master admin
        // turned scheduled backups off, told once (#13089).
        let is_reminder =
            !tells && is_reminder_due(&told, condition, now) && is_reminded_daily(subject, signals);
        if let Some(notice) = &notice {
            let kept = Some(notice.keep.clone());
            if told.told == ServerAlertCondition::Failing && told.about != kept {
                let about = kept;
                state.insert(
                    subject.name(),
                    SubjectState {
                        about,
                        ..told.clone()
                    },
                );
                has_state_changed = true;
            }
            if !tells && !is_reminder {
                continue;
            }
        } else if told.told == condition && !is_reminder {
            continue;
        }
        if !is_message_due(&told, condition, now) {
            continue;
        }
        let channels = settings.channels_for(subject, &signals.sending);
        // No channel can carry it: nothing is sent, and it waits for one.
        if channels.is_empty() {
            continue;
        }
        messages.push(SubjectMessage {
            subject,
            condition,
            channels,
            is_reminder,
            since: if is_reminder {
                told.since.clone().or_else(|| told.told_at.clone())
            } else {
                None
            },
            about: match notice {
                // A reminder names the global probes still stopped again.
                Some(notice) if is_reminder => Some(notice.keep),
                Some(notice) => notice.tell,
                None if condition == ServerAlertCondition::Failing => {
                    failing_things(subject, signals)
                }
                None => None,
            },
            is_gone: false,
        });
    }
    SubjectPlan {
        messages,
        state,
        has_state_changed,
    }
}

/// The state once a message was tried (`afterSending`): told, when a
/// channel took it; else only tried, to be tried again an hour later. While
/// it fails, when master admins were first told is kept.
pub fn after_sending(
    state: &SubjectStates,
    message: &SubjectMessage,
    took: bool,
    now: DateTime<Utc>,
) -> SubjectStates {
    let mut state = state.clone();
    let at = iso(now);
    let previous = state.get(message.subject.name()).cloned();
    if message.is_gone && took {
        if let Some(previous) = previous {
            let over = SubjectState {
                told_at: Some(at),
                ..over_without_a_word(previous)
            };
            state.insert(message.subject.name(), over);
        }
        return state;
    }
    let next = if took {
        let since = match (message.condition, &previous) {
            (ServerAlertCondition::Working, _) => None,
            (ServerAlertCondition::Failing, Some(previous))
                if previous.told == ServerAlertCondition::Failing =>
            {
                Some(
                    previous
                        .since
                        .clone()
                        .or_else(|| previous.told_at.clone())
                        .unwrap_or_else(|| at.clone()),
                )
            }
            (ServerAlertCondition::Failing, _) => Some(at.clone()),
        };
        // Told failing, every one it was about so far (#12953).
        let about = message
            .about
            .as_ref()
            .filter(|_| message.condition == ServerAlertCondition::Failing)
            .map(|about| {
                let mut named: Vec<String> = previous
                    .as_ref()
                    .filter(|previous| previous.told == ServerAlertCondition::Failing)
                    .and_then(|previous| previous.about.clone())
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|id| !about.contains(id))
                    .collect();
                named.extend(about.iter().cloned());
                named
            });
        SubjectState {
            told: message.condition,
            told_at: Some(at.clone()),
            tried_at: Some(at),
            about,
            since,
        }
    } else {
        SubjectState {
            told: previous
                .as_ref()
                .map_or(message.condition, |previous| previous.told),
            told_at: previous
                .as_ref()
                .and_then(|previous| previous.told_at.clone()),
            tried_at: Some(at),
            about: previous
                .as_ref()
                .and_then(|previous| previous.about.clone()),
            since: previous
                .as_ref()
                .and_then(|previous| previous.since.clone()),
        }
    };
    state.insert(message.subject.name(), next);
    state
}
