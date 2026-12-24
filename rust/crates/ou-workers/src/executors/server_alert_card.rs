//! What the Admin Dashboard's Outage Notifications card reads and sends
//! (`GET /global-config/server-alerts` and
//! `POST /global-config/server-alerts/destinations`):
//!
//! - whom an outage notification reaches now ([`reach`]): how many devices
//!   push reaches, and whether anyone is told when the server's email stops
//!   working;
//! - what each subject last told, and where a message about it goes now
//!   ([`told`]);
//! - a destination a master admin adds, read from what the card sends and
//!   checked before it is kept, refused in the card's words
//!   ([`destination_from_input`], [`destination_problem`] and
//!   [`destination_server_problem`]).
//!
//! The card's own names and sentences are held to these by
//! `tests/fixtures/outage_notifications.json`.

use chrono::{DateTime, SecondsFormat, Utc};
use ou_notifications::slack::is_valid_slack_incoming_webhook_url;
use ou_notifications::teams::is_valid_teams_incoming_webhook_url;
use serde_json::{json, Map, Value};

use crate::executors::finding_alerts::{
    master_admin_device_counts, read_alert_config, read_master_admins,
    read_state as read_finding_state, ServerAlertChannel, ServerAlertCondition,
    ServerAlertSettings, ServerAlertSubject, FINDING_ALERTS_STATE_KEY,
};
use crate::executors::server_alert_destinations::{
    reach_of, read_stored_destinations, DestinationKind, DestinationRegion, ServerAlertDestination,
    MAX_SERVER_ALERT_DESTINATIONS,
};
use crate::executors::server_sending_states::{
    read_server_sending_states, ServerSendingChannel, ServerSendingStates,
};
use crate::ExecutorDeps;

/// Every subject, in Node's order (`ServerAlertSubject`): the card's rows.
pub const ALL_SUBJECTS: [ServerAlertSubject; 21] = [
    ServerAlertSubject::Email,
    ServerAlertSubject::Sms,
    ServerAlertSubject::Call,
    ServerAlertSubject::Push,
    ServerAlertSubject::WhatsApp,
    ServerAlertSubject::Telegram,
    ServerAlertSubject::CustomChannels,
    ServerAlertSubject::SlackApp,
    ServerAlertSubject::MicrosoftTeamsApp,
    ServerAlertSubject::GlobalProbes,
    ServerAlertSubject::GlobalProbesBehind,
    ServerAlertSubject::GlobalProbesDisconnected,
    ServerAlertSubject::GlobalRunners,
    ServerAlertSubject::ProbeWorkRefused,
    ServerAlertSubject::BackgroundWork,
    ServerAlertSubject::ValkeyPressure,
    ServerAlertSubject::PostgresConnections,
    ServerAlertSubject::ClickhouseBackpressure,
    ServerAlertSubject::ClickhouseDisk,
    ServerAlertSubject::Backups,
    ServerAlertSubject::HealthFindings,
];

/// Whom an outage notification can reach (`ServerAlertReachFacts`): the
/// master admins who can be told, those of them with a device push
/// reaches, and those devices, each once.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReachCounts {
    /// Master admins neither disabled nor blocked.
    pub master_admins: usize,
    /// Of them, those with a device push reaches.
    pub master_admins_with_devices: usize,
    /// Their verified devices, each token once.
    pub devices: usize,
}

/// Whom an outage notification reaches now, as the card reads it
/// (`ServerAlertReach`). What matters is who is told when the server's email
/// stops working: push, SMS, or an alert destination elsewhere.
pub fn reach(
    settings: &ServerAlertSettings,
    sending: &ServerSendingStates,
    counts: ReachCounts,
) -> Value {
    let can_push = sending.can_send_now(ServerSendingChannel::Push);
    let can_sms = sending.can_send_now(ServerSendingChannel::Sms);
    let can_email = sending.can_send_now(ServerSendingChannel::Email);
    let has_number = settings.sms_number.is_some();
    let has_admin_email = settings.admin_notification_email.is_some();
    let is_fallback_on = settings.is_master_admins_fallback_on;
    let push_reaches = settings.is_push_on && can_push && counts.devices > 0;
    let sms_reaches = has_number && can_sms;
    let elsewhere = settings
        .destinations
        .map_or(0, |destinations| destinations.elsewhere);
    json!({
        "push": {
            "isOn": settings.is_push_on,
            "canSend": can_push,
            "reaches": push_reaches,
            "devices": counts.devices,
            "masterAdminsWithDevices": counts.master_admins_with_devices,
            "masterAdmins": counts.master_admins,
        },
        "sms": {
            "isOn": has_number,
            "canSend": can_sms,
            "reaches": sms_reaches,
        },
        "adminNotificationEmail": {
            "isOn": has_admin_email,
            "canSend": can_email,
            "reaches": has_admin_email && can_email,
        },
        "masterAdminsEmail": {
            "isOn": is_fallback_on,
            "canSend": can_email,
            "reaches": is_fallback_on && can_email && counts.master_admins > 0,
            "masterAdmins": counts.master_admins,
        },
        "reachesWhenEmailFails": push_reaches || sms_reaches || elsewhere > 0,
    })
}

fn parse_time(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

/// What a subject last told, as the job keeps it: `told` and `toldAt`, or
/// nothing when it told nothing yet or what is kept does not read.
fn last_told_of(entry: Option<&Value>) -> Option<(ServerAlertCondition, String)> {
    let entry = entry.and_then(Value::as_object)?;
    let told = ServerAlertCondition::read(entry.get("told"))?;
    let told_at = entry
        .get("toldAt")
        .and_then(Value::as_str)
        .filter(|text| parse_time(text).is_some())?;
    Some((told, told_at.to_string()))
}

/// What each subject last told, and where a message about it goes now: every
/// subject, in Node's order. OneUptime Health's findings are told finding by
/// finding: theirs is the last told of any.
pub fn told(
    state: Option<&Value>,
    sending: &ServerSendingStates,
    settings: &ServerAlertSettings,
) -> Value {
    let entries = state.and_then(Value::as_object);
    let findings =
        read_finding_state(entries.and_then(|entries| entries.get(FINDING_ALERTS_STATE_KEY)));
    let mut last_finding: Option<(ServerAlertCondition, String, DateTime<Utc>)> = None;
    for finding in findings.values() {
        let Some(told_at) = finding.told_at.as_deref() else {
            continue;
        };
        let Some(at) = parse_time(told_at) else {
            continue;
        };
        if last_finding
            .as_ref()
            .is_none_or(|(_, _, last_at)| at > *last_at)
        {
            last_finding = Some((finding.told, told_at.to_string(), at));
        }
    }

    let rows: Vec<Value> = ALL_SUBJECTS
        .iter()
        .map(|subject| {
            let last = if *subject == ServerAlertSubject::HealthFindings {
                last_finding
                    .as_ref()
                    .map(|(told, told_at, _)| (*told, told_at.clone()))
            } else {
                last_told_of(entries.and_then(|entries| entries.get(subject.name())))
            };
            let channels: Vec<&'static str> = settings
                .channels_for(*subject, sending)
                .into_iter()
                .map(ServerAlertChannel::name)
                .collect();
            json!({
                "subject": subject.name(),
                "told": last.as_ref().map(|(told, _)| told.name()),
                "toldAt": last.as_ref().map(|(_, told_at)| told_at.clone()),
                "channels": channels,
            })
        })
        .collect();
    Value::Array(rows)
}

/// What master admins chose, as the job reads it.
fn settings_of(
    config: &crate::executors::finding_alerts::AlertConfig,
    deps: &ExecutorDeps,
) -> ServerAlertSettings {
    let destinations = read_stored_destinations(config.destinations.as_deref(), &deps.env);
    ServerAlertSettings::of(
        config.sms_number.clone(),
        config.is_push_on,
        config.admin_notification_email.clone(),
        deps.billing_enabled,
        reach_of(&destinations),
    )
}

/// Whom outage notifications reach, counted as `MasterAdminRecipients` counts them.
async fn read_reach_counts(deps: &ExecutorDeps) -> Result<ReachCounts, sqlx::Error> {
    let master_admins = read_master_admins(&deps.pool).await?.len();
    let devices = master_admin_device_counts(&deps.pool).await?;
    Ok(ReachCounts {
        master_admins,
        master_admins_with_devices: devices.master_admins_with_devices,
        devices: devices.devices,
    })
}

/// The card's answer (`GET /global-config/server-alerts`, Node's
/// `ServerAlertsAnswer`): `{ reach, told }`, each `null` when it could not
/// be read - a reach that could not be worked out is never said to be
/// anyone, or no one.
pub async fn read_answer(deps: &ExecutorDeps) -> Value {
    let read = async {
        let config = read_alert_config(&deps.pool).await?;
        let sending = read_server_sending_states(&deps.pool, &deps.env).await?;
        Ok::<_, sqlx::Error>((config, sending))
    }
    .await;
    let (config, sending) = match read {
        Ok(read) => read,
        Err(err) => {
            tracing::warn!(error = %err, "Could not read whom outage notifications reach, nor what they told.");
            return json!({ "reach": Value::Null, "told": Value::Null });
        }
    };
    let settings = settings_of(&config, deps);
    let reach = match read_reach_counts(deps).await {
        Ok(counts) => reach(&settings, &sending, counts),
        Err(err) => {
            tracing::warn!(error = %err, "Could not read whom outage notifications reach.");
            Value::Null
        }
    };
    json!({
        "reach": reach,
        "told": told(config.state.as_ref(), &sending, &settings),
    })
}

/// Why a destination cannot be kept, in the card's words
/// (`SERVER_ALERT_DESTINATION_PROBLEMS`).
pub mod problems {
    /// No kind it knows.
    pub const KIND: &str = "Choose where to send the notifications.";
    /// No name, or a long one.
    pub const NAME: &str = "Give the destination a name of up to 100 characters.";
    /// Not a web address.
    pub const URL: &str = "Enter an address that starts with https:// or http://.";
    /// Not Slack's incoming webhook.
    pub const SLACK_URL: &str =
        "Enter a Slack incoming webhook URL. It starts with https://hooks.slack.com/services/.";
    /// Not Teams' incoming webhook or workflow.
    pub const TEAMS_URL: &str = "Enter a Microsoft Teams incoming webhook or workflow URL.";
    /// A webhook's secret too short or too long.
    pub const SECRET: &str =
        "Enter a shared secret of 16 to 500 characters. Each event is signed with it.";
    /// Not PagerDuty's or Opsgenie's key.
    pub const KEY: &str = "Enter the integration key.";
    /// Not another OneUptime's project API key.
    pub const API_KEY: &str = "Enter a project API key of that OneUptime.";
    /// Not a project on this server.
    pub const PROJECT: &str = "Choose a project on this server.";
    /// An on-call policy that is not an id.
    pub const ON_CALL_POLICY: &str =
        "The on-call policy is an ID: copy it from the policy's page, or leave it empty.";
    /// Ten kept already.
    pub const TOO_MANY: &str =
        "This server has 10 alert destinations already. Remove one to add another.";
    /// None kept by the id a test names.
    pub const NOT_FOUND: &str = "This alert destination was removed.";
}

/// The most characters of a destination's name (`MAX_NAME_LENGTH`).
const MAX_NAME_LENGTH: usize = 100;
/// The most characters of an address (`MAX_URL_LENGTH`).
const MAX_URL_LENGTH: usize = 2000;
/// A webhook's secret's length (`MIN_SECRET_LENGTH`, `MAX_SECRET_LENGTH`).
const SECRET_LENGTHS: std::ops::RangeInclusive<usize> = 16..=500;

/// Whether ten are kept already (`MAX_SERVER_ALERT_DESTINATIONS`).
pub fn is_full(kept: usize) -> bool {
    kept >= MAX_SERVER_ALERT_DESTINATIONS
}

/// A text's length as JavaScript counts it: in UTF-16 code units.
fn js_length(text: &str) -> usize {
    text.encode_utf16().count()
}

fn as_text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string()
}

/// An http or https address with a host, and nothing that is not one (`isWebAddress`).
fn is_web_address(value: &str) -> bool {
    if value.is_empty() || js_length(value) > MAX_URL_LENGTH {
        return false;
    }
    url::Url::parse(value).is_ok_and(|parsed| {
        matches!(parsed.scheme(), "https" | "http")
            && parsed.host_str().is_some_and(|host| !host.is_empty())
    })
}

/// A routing or API key: letters, digits, dashes and underscores, 16 to 128
/// of them (`INTEGRATION_KEY`).
fn is_integration_key(value: &str) -> bool {
    (16..=128).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// A UUID as `ObjectID.isValidUUID` reads one: `8-4-4-4-12` hex digits.
pub fn is_valid_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// A destination from what a master admin sent (`fromInput`), with its id
/// and when it was added; `None` for a kind it does not know. Check it with
/// [`destination_problem`] before keeping it.
pub fn destination_from_input(
    input: Option<&Value>,
    id: &str,
    now: DateTime<Utc>,
) -> Option<ServerAlertDestination> {
    let json = input.and_then(Value::as_object)?;
    let kind = json
        .get("kind")
        .and_then(Value::as_str)
        .and_then(DestinationKind::read)?;
    let mut destination = ServerAlertDestination {
        id: id.to_string(),
        kind,
        name: as_text(json.get("name")),
        url: String::new(),
        secret: String::new(),
        key: String::new(),
        region: DestinationRegion::Us,
        project_id: String::new(),
        on_call_policy_id: String::new(),
        added_at: now.to_rfc3339_opts(SecondsFormat::Millis, true),
    };
    match kind {
        DestinationKind::Webhook => {
            destination.url = as_text(json.get("url"));
            destination.secret = as_text(json.get("secret"));
        }
        DestinationKind::Slack | DestinationKind::MicrosoftTeams => {
            destination.url = as_text(json.get("url"));
        }
        DestinationKind::PagerDuty | DestinationKind::Opsgenie => {
            destination.key = as_text(json.get("key"));
            destination.region = DestinationRegion::read(json.get("region"));
        }
        DestinationKind::RemoteOneUptime => {
            destination.url = as_text(json.get("url")).trim_end_matches('/').to_string();
            destination.key = as_text(json.get("key"));
        }
        DestinationKind::ProjectOnThisServer => {
            destination.project_id = as_text(json.get("projectId"));
        }
    }
    if matches!(
        kind,
        DestinationKind::RemoteOneUptime | DestinationKind::ProjectOnThisServer
    ) {
        destination.on_call_policy_id = as_text(json.get("onCallPolicyId"));
    }
    Some(destination)
}

fn on_call_policy_problem(destination: &ServerAlertDestination) -> Option<&'static str> {
    (!destination.on_call_policy_id.is_empty() && !is_valid_uuid(&destination.on_call_policy_id))
        .then_some(problems::ON_CALL_POLICY)
}

/// Why `destination` cannot be kept, in the card's words, or `None` when it
/// can (`getProblem`). The server checks more: [`destination_server_problem`].
pub fn destination_problem(destination: Option<&ServerAlertDestination>) -> Option<&'static str> {
    let Some(destination) = destination else {
        return Some(problems::KIND);
    };
    if destination.name.is_empty() || js_length(&destination.name) > MAX_NAME_LENGTH {
        return Some(problems::NAME);
    }
    let url = destination.url.as_str();
    match destination.kind {
        DestinationKind::Webhook => {
            if !is_web_address(url) {
                return Some(problems::URL);
            }
            (!SECRET_LENGTHS.contains(&js_length(&destination.secret))).then_some(problems::SECRET)
        }
        DestinationKind::Slack => (!(url.starts_with("https://hooks.slack.com/services/")
            && is_web_address(url)))
        .then_some(problems::SLACK_URL),
        DestinationKind::MicrosoftTeams => {
            (!(url.starts_with("https://") && is_web_address(url))).then_some(problems::TEAMS_URL)
        }
        DestinationKind::PagerDuty | DestinationKind::Opsgenie => {
            (!is_integration_key(&destination.key)).then_some(problems::KEY)
        }
        DestinationKind::RemoteOneUptime => {
            if !is_web_address(url) {
                return Some(problems::URL);
            }
            if !is_valid_uuid(&destination.key) {
                return Some(problems::API_KEY);
            }
            on_call_policy_problem(destination)
        }
        DestinationKind::ProjectOnThisServer => {
            if !is_valid_uuid(&destination.project_id) {
                return Some(problems::PROJECT);
            }
            on_call_policy_problem(destination)
        }
    }
}

/// What only the server checks of an address (`getServerProblem`): the
/// hosts Slack's and Teams' senders post to. Whether a project is one of
/// this server's is for the caller, which reads the projects.
pub fn destination_server_problem(destination: &ServerAlertDestination) -> Option<&'static str> {
    match destination.kind {
        DestinationKind::Slack => {
            (!is_valid_slack_incoming_webhook_url(&destination.url)).then_some(problems::SLACK_URL)
        }
        DestinationKind::MicrosoftTeams => {
            (!is_valid_teams_incoming_webhook_url(&destination.url)).then_some(problems::TEAMS_URL)
        }
        _ => None,
    }
}

/// `destination` as Node keeps it (`toStored`, one entry): what its kind
/// does not use left out.
pub fn destination_to_stored(destination: &ServerAlertDestination) -> Value {
    let mut stored = Map::new();
    stored.insert("id".to_string(), json!(destination.id));
    stored.insert("kind".to_string(), json!(destination.kind.name()));
    stored.insert("name".to_string(), json!(destination.name));
    stored.insert("addedAt".to_string(), json!(destination.added_at));
    let mut keep = |name: &str, value: &str| {
        if !value.is_empty() {
            stored.insert(name.to_string(), json!(value));
        }
    };
    match destination.kind {
        DestinationKind::Webhook => {
            keep("url", &destination.url);
            keep("secret", &destination.secret);
        }
        DestinationKind::Slack | DestinationKind::MicrosoftTeams => keep("url", &destination.url),
        DestinationKind::PagerDuty | DestinationKind::Opsgenie => {
            keep("key", &destination.key);
            keep("region", destination.region.name());
        }
        DestinationKind::RemoteOneUptime => {
            keep("url", &destination.url);
            keep("key", &destination.key);
            keep("onCallPolicyId", &destination.on_call_policy_id);
        }
        DestinationKind::ProjectOnThisServer => {
            keep("projectId", &destination.project_id);
            keep("onCallPolicyId", &destination.on_call_policy_id);
        }
    }
    Value::Object(stored)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executors::server_alert_destinations::DestinationReach;
    use crate::executors::server_sending_states::{ServerChannelState, ServerSendingState};

    fn settings(push: bool, sms: Option<&str>, email: Option<&str>) -> ServerAlertSettings {
        ServerAlertSettings::of(
            sms.map(str::to_string),
            Some(push),
            email.map(str::to_string),
            false,
            None,
        )
    }

    fn working() -> ServerSendingStates {
        ServerSendingStates::default()
    }

    fn input(value: Value) -> Option<ServerAlertDestination> {
        destination_from_input(Some(&value), "dest-1", Utc::now())
    }

    #[test]
    fn push_reaches_only_a_device_and_email_failing_is_reached_by_push_or_sms() {
        let counts = ReachCounts {
            master_admins: 2,
            master_admins_with_devices: 1,
            devices: 3,
        };
        // Every channel set up and untested: each can send.
        let sending = working();
        let answer = reach(&settings(true, None, None), &sending, counts);
        assert_eq!(
            answer["push"],
            json!({ "isOn": true, "canSend": true, "reaches": true, "devices": 3, "masterAdminsWithDevices": 1, "masterAdmins": 2 })
        );
        assert_eq!(
            answer["sms"],
            json!({ "isOn": false, "canSend": true, "reaches": false })
        );
        assert_eq!(answer["reachesWhenEmailFails"], true);

        // No device: push reaches nobody, and nothing else does when email fails.
        let none = reach(
            &settings(true, None, Some("ops@example.com")),
            &sending,
            ReachCounts {
                devices: 0,
                ..counts
            },
        );
        assert_eq!(none["push"]["reaches"], false);
        assert_eq!(none["reachesWhenEmailFails"], false);
        assert_eq!(none["adminNotificationEmail"]["isOn"], true);
        assert_eq!(none["masterAdminsEmail"]["masterAdmins"], 2);

        // A destination elsewhere is told when email fails.
        let mut with_destination = settings(false, None, None);
        with_destination.destinations = Some(DestinationReach {
            elsewhere: 1,
            on_this_server: 0,
        });
        assert_eq!(
            reach(&with_destination, &sending, ReachCounts::default())["reachesWhenEmailFails"],
            true
        );
    }

    #[test]
    fn a_channel_that_cannot_send_reaches_nobody() {
        let mut sending = working();
        sending.sms = ServerChannelState {
            state: ServerSendingState::NotSetUp,
            ..ServerChannelState::untested()
        };
        let answer = reach(
            &settings(false, Some("+15550100"), None),
            &sending,
            ReachCounts::default(),
        );
        assert_eq!(
            answer["sms"],
            json!({ "isOn": true, "canSend": false, "reaches": false })
        );
        assert_eq!(answer["reachesWhenEmailFails"], false);
    }

    /// Each way counts only while it is turned on, the server can send by it
    /// and it has someone to reach - and someone is told when the server's
    /// email fails by push, SMS or a destination elsewhere alone.
    #[test]
    fn a_way_reaches_someone_while_it_is_on_can_send_and_has_someone_to_reach() {
        let state = |state: ServerSendingState| ServerChannelState {
            state,
            ..ServerChannelState::untested()
        };
        let every_way = settings(true, Some("+15550100"), Some("ops@example.com"));
        let with_destinations = |elsewhere: usize, on_this_server: usize| ServerAlertSettings {
            destinations: Some(DestinationReach {
                elsewhere,
                on_this_server,
            }),
            ..settings(false, None, None)
        };
        let one_of_each = ReachCounts {
            master_admins: 1,
            master_admins_with_devices: 1,
            devices: 1,
        };
        let no_device = ReachCounts {
            master_admins: 1,
            ..ReachCounts::default()
        };
        // Whom push, SMS, the Admin Notification Email and each master
        // admin's own email reach; and whether anyone is told when email fails.
        for (what, chosen, sending, counts, reaches, is_told_when_email_fails) in [
            (
                "every way",
                every_way.clone(),
                working(),
                one_of_each,
                [true, true, true, true],
                true,
            ),
            (
                "every way, while email fails",
                every_way.clone(),
                ServerSendingStates {
                    email: state(ServerSendingState::Failing),
                    ..working()
                },
                one_of_each,
                [true, true, false, false],
                true,
            ),
            (
                "every way, and no master admin left",
                every_way,
                working(),
                ReachCounts::default(),
                [false, true, true, false],
                true,
            ),
            (
                "a new server, whose master admin has no device",
                settings(true, None, None),
                working(),
                no_device,
                [false, false, false, true],
                false,
            ),
            (
                "push turned off, with a device",
                settings(false, None, None),
                working(),
                one_of_each,
                [false, false, false, true],
                false,
            ),
            (
                "push the server cannot send",
                settings(true, None, None),
                ServerSendingStates {
                    push: state(ServerSendingState::NotSetUp),
                    ..working()
                },
                one_of_each,
                [false, false, false, true],
                false,
            ),
            (
                "a number, while SMS fails",
                settings(false, Some("+15550100"), None),
                ServerSendingStates {
                    sms: state(ServerSendingState::Failing),
                    ..working()
                },
                one_of_each,
                [false, false, false, true],
                false,
            ),
            (
                "a server that bills its projects, and nothing chosen",
                ServerAlertSettings::of(None, None, None, true, None),
                working(),
                one_of_each,
                [false, false, false, false],
                false,
            ),
            (
                "a destination elsewhere",
                with_destinations(1, 0),
                working(),
                no_device,
                [false, false, false, true],
                true,
            ),
            // It pages through this server's email too.
            (
                "a project on this server",
                with_destinations(0, 1),
                working(),
                no_device,
                [false, false, false, true],
                false,
            ),
        ] {
            let answer = reach(&chosen, &sending, counts);
            let reached = ["push", "sms", "adminNotificationEmail", "masterAdminsEmail"]
                .map(|way| answer[way]["reaches"] == true);
            assert_eq!(reached, reaches, "{what}");
            assert_eq!(
                answer["reachesWhenEmailFails"], is_told_when_email_fails,
                "{what}"
            );
        }
    }

    #[test]
    fn every_subject_is_listed_with_the_channels_that_carry_it() -> Result<(), String> {
        let state = json!({
            "email": { "told": "failing", "toldAt": "2026-12-01T10:00:00.000Z" },
            "backups": { "told": "failing", "toldAt": "2026-11-01T10:00:00.000Z" },
            "sms": { "told": "working" },
            "findings": {
                "a": { "told": "failing", "openedAt": "2026-12-01T09:00:00.000Z", "since": "2026-12-01T09:00:00.000Z", "toldAt": "2026-12-01T09:05:00.000Z" },
                "b": { "told": "working", "openedAt": "2026-12-02T09:00:00.000Z", "since": "2026-12-02T09:00:00.000Z", "toldAt": "2026-12-02T09:05:00.000Z" },
            },
        });
        let rows = told(
            Some(&state),
            &working(),
            &settings(true, Some("+15550100"), Some("ops@example.com")),
        );
        let rows = rows.as_array().ok_or("rows")?;
        assert_eq!(rows.len(), ALL_SUBJECTS.len());
        let subjects: Vec<&str> = rows
            .iter()
            .filter_map(|row| row["subject"].as_str())
            .collect();
        let expected: Vec<&str> = ALL_SUBJECTS.iter().map(|subject| subject.name()).collect();
        assert_eq!(subjects, expected);

        let row = |name: &str| {
            rows.iter()
                .find(|row| row["subject"] == name)
                .cloned()
                .unwrap_or(Value::Null)
        };
        assert_eq!(row("email")["told"], "failing");
        assert_eq!(row("email")["toldAt"], "2026-12-01T10:00:00.000Z");
        // Never through the email it is about.
        assert!(!row("email")["channels"]
            .as_array()
            .ok_or("channels")?
            .contains(&json!("email")));
        // Told nothing yet: nothing kept reads.
        assert_eq!(row("sms")["told"], Value::Null);
        assert_eq!(row("sms")["toldAt"], Value::Null);
        // Every subject is told here: every channel master admins chose carries it.
        assert_eq!(row("backups")["told"], "failing");
        assert_eq!(
            row("backups")["channels"],
            json!(["push", "sms", "email", "masterAdmins"])
        );
        assert_ne!(row("slackApp")["channels"], json!([]));
        assert_ne!(row("probeWorkRefused")["channels"], json!([]));
        // Told here: every channel master admins chose carries it.
        assert_eq!(
            row("whatsapp")["channels"],
            json!(["push", "sms", "email", "masterAdmins"])
        );
        // The findings: the last told of any.
        assert_eq!(row("healthFindings")["told"], "working");
        assert_eq!(row("healthFindings")["toldAt"], "2026-12-02T09:05:00.000Z");
        assert_ne!(row("healthFindings")["channels"], json!([]));
        Ok(())
    }

    const API_KEY: &str = "4f8a2b6c-1d3e-4f5a-8b9c-0d1e2f3a4b5c";
    const ON_CALL_POLICY: &str = "5f8a2b6c-1d3e-4f5a-8b9c-0d1e2f3a4b5c";
    const PROJECT: &str = "6F8A2B6C-1D3E-4F5A-8B9C-0D1E2F3A4B5C";
    const SECRET: &str = "0123456789abcdef";

    /// Every field the card can send, with room around each: a kind keeps
    /// its own, trimmed, and nothing of another's.
    #[test]
    fn a_destination_keeps_the_fields_of_its_kind_alone() -> Result<(), &'static str> {
        let url = "https://ops.example.com/oneuptime";
        for (kind, kept) in [
            (
                "webhook",
                json!({ "url": format!("{url}//"), "secret": SECRET }),
            ),
            ("slack", json!({ "url": format!("{url}//") })),
            ("microsoftTeams", json!({ "url": format!("{url}//") })),
            ("pagerDuty", json!({ "key": API_KEY, "region": "eu" })),
            ("opsgenie", json!({ "key": API_KEY, "region": "eu" })),
            // Another OneUptime's address is joined with a path: no slash at its end.
            (
                "remoteOneUptime",
                json!({ "url": url, "key": API_KEY, "onCallPolicyId": ON_CALL_POLICY }),
            ),
            (
                "projectOnThisServer",
                json!({ "projectId": PROJECT, "onCallPolicyId": ON_CALL_POLICY }),
            ),
        ] {
            let sent = json!({
                "kind": kind,
                "name": " Ops ",
                "url": format!(" {url}// "),
                "secret": format!(" {SECRET} "),
                "key": format!(" {API_KEY} "),
                "region": "eu",
                "projectId": format!(" {PROJECT} "),
                "onCallPolicyId": format!(" {ON_CALL_POLICY} "),
            });
            let mut stored = destination_to_stored(&input(sent).ok_or(kind)?);
            let fields = stored.as_object_mut().ok_or(kind)?;
            assert_eq!(fields.remove("id"), Some(json!("dest-1")), "{kind}");
            assert_eq!(fields.remove("kind"), Some(json!(kind)));
            assert_eq!(fields.remove("name"), Some(json!("Ops")), "{kind}");
            assert!(fields.remove("addedAt").is_some(), "{kind}");
            assert_eq!(stored, kept, "{kind}");
        }
        Ok(())
    }

    /// PagerDuty's and Opsgenie's service region is the US unless the EU is chosen.
    #[test]
    fn a_region_that_is_not_the_eu_is_the_us() {
        for (region, read) in [
            (json!("eu"), DestinationRegion::Eu),
            (json!("us"), DestinationRegion::Us),
            (json!("mars"), DestinationRegion::Us),
            (Value::Null, DestinationRegion::Us),
        ] {
            for kind in ["pagerDuty", "opsgenie"] {
                let sent = json!({ "kind": kind, "name": "Ops", "key": API_KEY, "region": region });
                assert_eq!(
                    input(sent).map(|destination| destination.region),
                    Some(read),
                    "{kind} {region}"
                );
            }
        }
    }

    /// What is kept, and what is refused with why, at both ends of each limit.
    #[test]
    fn a_destination_is_checked_in_the_card_s_words() {
        let webhook = |name: &str, url: &str, secret: &str| json!({ "kind": "webhook", "name": name, "url": url, "secret": secret });
        let named = |kind: &str, field: &str, value: &str| json!({ "kind": kind, "name": "Ops", field: value });
        let remote = |url: &str, key: &str, policy: &str| {
            json!({
                "kind": "remoteOneUptime", "name": "Ops", "url": url, "key": key,
                "onCallPolicyId": policy,
            })
        };
        let hook = "https://hooks.example.com/oneuptime";
        let address_of = |length: usize| format!("{hook}/{}", "x".repeat(length - hook.len() - 1));
        let cloud = "https://oneuptime.example.com";
        for (sent, problem) in [
            // A kind it knows, and a name.
            (Value::Null, Some(problems::KIND)),
            (json!({ "name": "Ops" }), Some(problems::KIND)),
            (named("carrierPigeon", "url", hook), Some(problems::KIND)),
            (webhook(" ", hook, SECRET), Some(problems::NAME)),
            (webhook(&"x".repeat(100), hook, SECRET), None),
            (
                webhook(&"x".repeat(101), hook, SECRET),
                Some(problems::NAME),
            ),
            // A webhook: an address of this network is as good, and its secret is long enough.
            (webhook("Ops", hook, SECRET), None),
            (webhook("Ops", "http://10.0.0.5:8080/hook", SECRET), None),
            (webhook("Ops", "", SECRET), Some(problems::URL)),
            (
                webhook("Ops", "ftp://a.example.com", SECRET),
                Some(problems::URL),
            ),
            (
                webhook("Ops", "a.example.com/hook", SECRET),
                Some(problems::URL),
            ),
            (webhook("Ops", &address_of(2000), SECRET), None),
            (
                webhook("Ops", &address_of(2001), SECRET),
                Some(problems::URL),
            ),
            (
                webhook("Ops", hook, &"s".repeat(15)),
                Some(problems::SECRET),
            ),
            (webhook("Ops", hook, &"s".repeat(16)), None),
            (webhook("Ops", hook, &"s".repeat(500)), None),
            (
                webhook("Ops", hook, &"s".repeat(501)),
                Some(problems::SECRET),
            ),
            // Chats.
            (
                named("slack", "url", "https://hooks.slack.com/services/T0/B0/abc"),
                None,
            ),
            (
                named("slack", "url", "https://example.com/services/T0/B0/abc"),
                Some(problems::SLACK_URL),
            ),
            (
                named("slack", "url", "http://hooks.slack.com/services/T0/B0/abc"),
                Some(problems::SLACK_URL),
            ),
            (
                named(
                    "microsoftTeams",
                    "url",
                    "https://example.webhook.office.com/x",
                ),
                None,
            ),
            (
                named(
                    "microsoftTeams",
                    "url",
                    "http://example.webhook.office.com/x",
                ),
                Some(problems::TEAMS_URL),
            ),
            // Keys.
            (named("pagerDuty", "key", "R0UTINGKEY_01234"), None),
            (
                named("pagerDuty", "key", "R0UTINGKEY_0123"),
                Some(problems::KEY),
            ),
            (named("pagerDuty", "key", &"k".repeat(128)), None),
            (
                named("pagerDuty", "key", &"k".repeat(129)),
                Some(problems::KEY),
            ),
            (named("opsgenie", "key", API_KEY), None),
            (
                named("opsgenie", "key", "a key with spaces in it"),
                Some(problems::KEY),
            ),
            // Another OneUptime, with an on-call policy of its project or without.
            (remote(cloud, API_KEY, ""), None),
            (remote(cloud, API_KEY, ON_CALL_POLICY), None),
            (
                remote("oneuptime.example.com", API_KEY, ""),
                Some(problems::URL),
            ),
            (remote(cloud, "not-a-key", ""), Some(problems::API_KEY)),
            (
                remote(cloud, API_KEY, "Platform"),
                Some(problems::ON_CALL_POLICY),
            ),
            // A project on this server.
            (named("projectOnThisServer", "projectId", PROJECT), None),
            (
                named("projectOnThisServer", "projectId", "platform"),
                Some(problems::PROJECT),
            ),
            (
                json!({
                    "kind": "projectOnThisServer", "name": "Ops", "projectId": PROJECT,
                    "onCallPolicyId": "Platform",
                }),
                Some(problems::ON_CALL_POLICY),
            ),
        ] {
            assert_eq!(
                destination_problem(input(sent.clone()).as_ref()),
                problem,
                "{sent}"
            );
        }
        assert_eq!(destination_problem(None), Some(problems::KIND));
    }

    #[test]
    fn the_server_checks_slack_and_teams_hosts() {
        let spoofed = input(
            json!({ "kind": "slack", "name": "Ops", "url": "https://hooks.slack.com.evil.example/services/T/B/C" }),
        );
        assert_eq!(
            spoofed.as_ref().and_then(destination_server_problem),
            Some(problems::SLACK_URL)
        );
        let teams = input(
            json!({ "kind": "microsoftTeams", "name": "Ops", "url": "https://example.com/webhook" }),
        );
        assert_eq!(
            teams.as_ref().and_then(destination_server_problem),
            Some(problems::TEAMS_URL)
        );
        let webhook = input(
            json!({ "kind": "webhook", "name": "Ops", "url": "https://example.com", "secret": "0123456789abcdef" }),
        );
        assert_eq!(webhook.as_ref().and_then(destination_server_problem), None);
    }

    #[test]
    fn a_destination_is_kept_as_node_keeps_it_and_read_back_whole() -> Result<(), String> {
        let remote = input(json!({ "kind": "remoteOneUptime", "name": "Ops", "url": "https://oneuptime.example.com", "key": "4f8a2b6c-1d3e-4f5a-8b9c-0d1e2f3a4b5c", "onCallPolicyId": "5f8a2b6c-1d3e-4f5a-8b9c-0d1e2f3a4b5c" }))
            .ok_or("expected a destination")?;
        let stored = destination_to_stored(&remote);
        assert_eq!(stored["kind"], "remoteOneUptime");
        assert_eq!(stored.get("secret"), None);
        assert_eq!(stored.get("projectId"), None);
        let read = crate::executors::server_alert_destinations::read_destinations(Some(
            &Value::String(Value::Array(vec![stored]).to_string()),
        ));
        assert_eq!(read, vec![remote]);
        assert!(is_full(10));
        assert!(!is_full(9));
        Ok(())
    }
}
