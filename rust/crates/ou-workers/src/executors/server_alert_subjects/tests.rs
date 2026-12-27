use super::planning::*;
use super::signals::*;
use super::wording::*;
use super::*;
use crate::executors::finding_alerts::{
    ServerAlertChannel, ServerAlertCondition, ServerAlertSettings, ServerAlertSubject,
    SERVER_ALERT_SEE_WHY,
};
use crate::executors::server_sending_states::{ServerExtendedChannel, ServerSendingStates};
use crate::probe_behind::{GlobalProbeBehind, BEHIND_ON_DEVICE_POLLS};
use chrono::{DateTime, Duration, Utc};
use ou_admin::clickhouse_health::INSERT_BACKPRESSURE_KEY;
use ou_admin::custom_channels::CustomChannelFact;
use ou_admin::global_probes_disconnected::{DisconnectedGlobalProbe, GlobalProbesDisconnected};
use ou_admin::instance_capacity::{ClickhouseDiskReading, ClickhouseDiskSettings};
use ou_admin::own_work::GlobalRunner;
use ou_admin::probe_work_refusals::ProbeWorkRefusals;
use ou_admin::server_setup_backups::{BackupFacts, BackupScheduleStop};
use ou_admin::valkey_health::ValkeyPressure;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_notifications::workspace_app_health::{
    WorkspaceApp, WorkspaceAppProblem, WorkspaceAppState, WorkspaceAppStatus,
};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::executors::server_sending_states::state_of;

mod gone;
mod over_time;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn at(text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
    Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
}

fn signals_with_email(entry: Value) -> SubjectSignals {
    SubjectSignals::of_sending(ServerSendingStates {
        email: state_of(None, Some(&entry)),
        ..ServerSendingStates::default()
    })
}

fn self_hosted() -> ServerAlertSettings {
    ServerAlertSettings::of(None, Some(true), None, false, None)
}

#[test]
fn a_subject_failing_at_the_first_look_is_told_once_but_a_channel_is_only_noted() {
    assert_eq!(
        first_look(ServerAlertSubject::Email, ServerAlertCondition::Failing).told,
        ServerAlertCondition::Working
    );
    assert_eq!(
        first_look(ServerAlertSubject::Sms, ServerAlertCondition::Failing).told,
        ServerAlertCondition::Failing
    );
    assert_eq!(
        first_look(
            ServerAlertSubject::GlobalProbes,
            ServerAlertCondition::Working
        )
        .told,
        ServerAlertCondition::Working
    );
}

#[test]
fn email_that_stops_is_told_through_push_never_through_email() -> TestResult {
    let now = at("2026-12-16T10:00:00.000Z")?;
    // The email fails: push carries it; the master admins' own email,
    // which goes through what failed, does not.
    let signals = signals_with_email(json!({"failingSince": "2026-12-16T09:00:00.000Z"}));
    let plan = plan(&signals, &SubjectStates::new(), &self_hosted(), now);
    assert!(plan.has_state_changed);
    assert_eq!(plan.messages.len(), 1);
    let message = &plan.messages[0];
    assert_eq!(message.subject, ServerAlertSubject::Email);
    assert_eq!(message.channels, vec![ServerAlertChannel::Push]);
    assert_eq!(
        text(message, "status.example.com", &signals, now),
        (
            "Email from status.example.com stopped working".to_string(),
            "Email from status.example.com stopped working: nobody gets email from it until it is fixed. See why in the Admin Dashboard, under Settings > Emails.".to_string()
        )
    );
    // Told: nothing more until it changes, or a day on.
    let told = after_sending(&plan.state, message, true, now);
    let email = told.get("email").ok_or("kept")?;
    assert_eq!(email.told, ServerAlertCondition::Failing);
    assert_eq!(email.since.as_deref(), Some("2026-12-16T10:00:00.000Z"));
    let later = plan_at(&signals, &told, now + Duration::hours(2));
    assert!(later.messages.is_empty());

    // A day on, a reminder, saying for how long.
    let day_on = now + Duration::hours(25);
    let reminder = plan_at(&signals, &told, day_on);
    assert_eq!(reminder.messages.len(), 1);
    assert!(reminder.messages[0].is_reminder);
    let (title, body) = text(
        &reminder.messages[0],
        "status.example.com",
        &signals,
        day_on,
    );
    assert_eq!(
        title,
        "Still, after 25 hours: Email from status.example.com stopped working"
    );
    assert!(
        body.starts_with("Still, after 25 hours: Email from"),
        "{body}"
    );
    let reminded = after_sending(&told, &reminder.messages[0], true, day_on);
    assert_eq!(
        reminded
            .get("email")
            .and_then(|state| state.since.as_deref()),
        Some("2026-12-16T10:00:00.000Z")
    );

    // It works again: told on the next look, though told within the hour.
    let works = signals_with_email(json!({"lastSucceededAt": "2026-12-17T11:05:00.000Z"}));
    let clear = plan_at(&works, &reminded, day_on + Duration::minutes(5));
    assert_eq!(clear.messages.len(), 1);
    assert_eq!(clear.messages[0].condition, ServerAlertCondition::Working);
    let cleared = after_sending(
        &reminded,
        &clear.messages[0],
        true,
        day_on + Duration::minutes(5),
    );
    assert_eq!(
        cleared.get("email").and_then(|state| state.since.clone()),
        None
    );
    Ok(())
}

fn plan_at(signals: &SubjectSignals, state: &SubjectStates, now: DateTime<Utc>) -> SubjectPlan {
    plan(signals, state, &self_hosted(), now)
}

#[test]
fn a_message_no_channel_took_is_tried_again_an_hour_later() -> TestResult {
    let now = at("2026-12-16T10:00:00.000Z")?;
    let signals = signals_with_email(json!({"failingSince": "2026-12-16T09:00:00.000Z"}));
    let first = plan_at(&signals, &SubjectStates::new(), now);
    let tried = after_sending(&first.state, &first.messages[0], false, now);
    let email = tried.get("email").ok_or("kept")?;
    assert_eq!(email.told, ServerAlertCondition::Working);
    assert_eq!(email.told_at, None);
    assert!(plan_at(&signals, &tried, now + Duration::minutes(30))
        .messages
        .is_empty());
    assert_eq!(
        plan_at(&signals, &tried, now + Duration::minutes(61))
            .messages
            .len(),
        1
    );
    Ok(())
}

#[test]
fn nothing_is_said_of_what_was_not_read_nor_of_a_server_without_global_probes() -> TestResult {
    let now = at("2026-12-16T10:00:00.000Z")?;
    let none = SubjectSignals::of_sending(ServerSendingStates::default());
    let plan = plan_at(&none, &SubjectStates::new(), now);
    assert!(plan.messages.is_empty());
    assert!(!plan.has_state_changed);

    let mut probes = none.clone();
    probes.global_probes = Some(GlobalProbesCount {
        total: 2,
        reporting: 0,
    });
    let told = plan_at(&probes, &SubjectStates::new(), now);
    assert_eq!(told.messages[0].subject, ServerAlertSubject::GlobalProbes);
    let state = after_sending(&told.state, &told.messages[0], true, now);
    probes.global_probes = Some(GlobalProbesCount {
        total: 2,
        reporting: 1,
    });
    let back = plan_at(&probes, &state, now + Duration::minutes(5));
    assert_eq!(
        text(&back.messages[0], "status.example.com", &probes, now),
        (
            "Global probes of status.example.com report again".to_string(),
            "Global probes of status.example.com report again: 1 of 2.".to_string()
        )
    );
    Ok(())
}

#[test]
fn the_queues_are_judged_and_said_by_the_most_important() -> TestResult {
    let queues = vec![
        ("Worker".to_string(), Some(0), Some(0)),
        ("WorkerCritical".to_string(), Some(0), Some(0)),
        ("WorkerNotifications".to_string(), Some(2), Some(3)),
    ];
    let signal = evaluate_background_work(&queues).ok_or("judged")?;
    assert!(signal.is_failing);
    assert_eq!(signal.without_workers, vec!["WorkerCritical", "Worker"]);
    assert_eq!(signal.overdue, Some(("WorkerNotifications".to_string(), 3)));
    assert_eq!(
        background_work_text(true, "s", Some(&signal)).1,
        format!("No server takes jobs from WorkerCritical, Worker, so on-call paging and escalations wait. {SERVER_ALERT_SEE_WHY}")
    );
    let late = evaluate_background_work(&[("Worker".to_string(), Some(1), Some(1))]);
    assert_eq!(
        late.as_ref().map(|late| background_work_text(true, "s", Some(late)).1),
        Some(format!("1 scheduled job of the Worker queue is more than five minutes late. {SERVER_ALERT_SEE_WHY}"))
    );
    assert_eq!(
        evaluate_background_work(&[("Worker".to_string(), None, None)]),
        None
    );
    assert_eq!(
        evaluate_background_work(&[("Worker".to_string(), Some(1), Some(0))]).map(|s| s.is_failing),
        Some(false)
    );
    Ok(())
}

#[test]
fn postgres_and_clickhouse_are_told_at_their_lines_and_quiet_in_between() {
    assert_eq!(
        evaluate_postgres_connections(90, 100).map(|s| s.is_failing),
        Some(true)
    );
    assert_eq!(evaluate_postgres_connections(85, 100), None);
    assert_eq!(
        evaluate_postgres_connections(79, 100).map(|s| s.is_failing),
        Some(false)
    );
    assert_eq!(evaluate_postgres_connections(1, 0), None);
    assert_eq!(
        evaluate_postgres_connections(91, 100)
            .map(|signal| postgres_connections_text(true, "s", Some(signal)).1),
        Some(format!("PostgreSQL on s is using 91 of 100 connections (91%), and new queries may fail. {SERVER_ALERT_SEE_WHY}"))
    );

    let disk = |used: f64| ClickhouseDiskReading {
        host: "ch-1".to_string(),
        disk_name: "default".to_string(),
        used_bytes: used,
        total_bytes: 100.0,
        forecast: None,
    };
    let full = evaluate_clickhouse_disk(&[disk(50.0), disk(93.5)], None);
    assert_eq!(
        full.as_ref().map(|s| (s.is_failing, s.critical_percent)),
        Some((true, 90.0))
    );
    assert_eq!(
        full.as_ref().map(|signal| clickhouse_disk_text(true, "s", Some(signal)).1),
        Some(format!("ClickHouse's disk default on ch-1 is 93% full. Once it is full, ClickHouse stops saving telemetry. {SERVER_ALERT_SEE_WHY}"))
    );
    assert_eq!(evaluate_clickhouse_disk(&[disk(87.0)], None), None);
    assert_eq!(
        evaluate_clickhouse_disk(&[disk(84.0)], None).map(|s| s.is_failing),
        Some(false)
    );
    // A master admin's own line.
    assert_eq!(
        evaluate_clickhouse_disk(&[disk(93.0)], Some(near_limit_from(95.0))),
        None
    );
}

/// ClickHouse's disk near its limit from this share, as a master admin chose.
fn near_limit_from(near_limit_percent: f64) -> ClickhouseDiskSettings {
    ClickhouseDiskSettings {
        is_notification_on: true,
        near_limit_percent,
    }
}

#[test]
fn a_channel_that_stops_says_for_how_long_and_what_twilio_said() -> TestResult {
    let now = at("2026-12-16T12:00:00.000Z")?;
    let sending = ServerSendingStates {
        sms: state_of(
            None,
            Some(&json!({
                "failingSince": "2026-12-16T09:00:00.000Z",
                "lastFailure": "Not delivered: Twilio error 30007 at the carrier.",
            })),
        ),
        ..ServerSendingStates::default()
    };
    assert_eq!(
        channel_text(ServerAlertSubject::Sms, true, "s", Some(&sending.sms), now),
        (
            "SMS from s stopped working".to_string(),
            "SMS from s has been failing for 3 hours, so on-call pages by SMS do not reach anyone. Twilio error 30007: Twilio or the carrier filtered the SMS as spam. See why in the Admin Dashboard, under Settings > Call and SMS.".to_string()
        )
    );
    assert_eq!(
        channel_text(
            ServerAlertSubject::Push,
            false,
            "s",
            Some(&sending.push),
            now
        )
        .0,
        "Push notifications from s work again"
    );
    assert_eq!(
        twilio_code_words(Some("Twilio error 12345 happened")).as_deref(),
        Some("Twilio error 12345.")
    );
    assert_eq!(twilio_code_words(Some("Twilio error 1234")), None);
    assert_eq!(twilio_code_words(Some("Twilio error 01234")), None);
    assert_eq!(
        twilio_code_words(Some("Twilio error 300071")).as_deref(),
        Some("Twilio error 300071.")
    );
    Ok(())
}

fn custom_channel(name: &str, pages_everyone: bool, health: Value) -> CustomChannelFact {
    ou_admin::custom_channels::fact_of(name, Some(name), pages_everyone, Some(&health))
}

#[test]
fn whatsapp_and_telegram_stand_where_their_own_statuses_say() -> TestResult {
    let now = at("2026-12-16T12:00:00.000Z")?;
    let settings = crate::executors::server_sending_states::ServerExtendedSettings {
        whatsapp_access_token: Some("token".to_string()),
        whatsapp_phone_number_id: Some("1234".to_string()),
        telegram_bot_token: Some("bot".to_string()),
    };
    let failing = json!({"failingSince": "2026-12-16T10:00:00.000Z", "lastFailure": "Meta refused: (#131030) Recipient not allowed"});
    let working = json!({"lastSucceededAt": "2026-12-16T11:00:00.000Z"});
    let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
    signals.extended_channels = Some(vec![
        crate::executors::server_sending_states::extended_state_of(
            ServerExtendedChannel::WhatsApp,
            &settings,
            Some(&failing),
        ),
        crate::executors::server_sending_states::extended_state_of(
            ServerExtendedChannel::Telegram,
            &settings,
            Some(&working),
        ),
    ]);
    assert_eq!(
        condition(ServerAlertSubject::WhatsApp, &signals),
        Some(ServerAlertCondition::Failing)
    );
    assert_eq!(
        condition(ServerAlertSubject::Telegram, &signals),
        Some(ServerAlertCondition::Working)
    );
    // A failing WhatsApp says for how long, never what Meta said.
    assert_eq!(
        channel_text(
            ServerAlertSubject::WhatsApp,
            true,
            "s",
            channel_state(ServerAlertSubject::WhatsApp, &signals),
            now
        ),
        (
            "WhatsApp messages from s stopped working".to_string(),
            "WhatsApp messages from s have been failing for 2 hours, so notifications by WhatsApp do not reach anyone. See why in the Admin Dashboard, under Settings > WhatsApp.".to_string()
        )
    );
    assert_eq!(
        channel_text(ServerAlertSubject::Telegram, false, "s", None, now),
        (
            "Telegram messages from s work again".to_string(),
            "Telegram messages from s go out again.".to_string()
        )
    );
    // Like SMS, a channel failing at the first look is only noted.
    assert_eq!(
        first_look(ServerAlertSubject::Telegram, ServerAlertCondition::Failing).told,
        ServerAlertCondition::Failing
    );
    // Not read, or not set up: nothing to say.
    let none = SubjectSignals::of_sending(ServerSendingStates::default());
    assert_eq!(condition(ServerAlertSubject::WhatsApp, &none), None);
    let mut unset = SubjectSignals::of_sending(ServerSendingStates::default());
    unset.extended_channels = Some(vec![
        crate::executors::server_sending_states::extended_state_of(
            ServerExtendedChannel::Telegram,
            &crate::executors::server_sending_states::ServerExtendedSettings::default(),
            Some(&failing),
        ),
    ]);
    assert_eq!(condition(ServerAlertSubject::Telegram, &unset), None);
    Ok(())
}

#[test]
fn custom_channels_are_told_by_name_and_why_never_their_url() {
    let failing = |status: u64| json!({"failingSince": "2026-12-16T10:00:00.000Z", "failure": "http-status", "statusCode": status});
    let delivered = json!({"lastSucceededAt": "2026-12-16T11:00:00.000Z"});
    let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
    // None on, or none that delivered or failed: nothing to say.
    assert_eq!(
        condition(ServerAlertSubject::CustomChannels, &signals),
        None
    );
    signals.custom_channels = Some(vec![custom_channel("Pager", true, json!({}))]);
    assert_eq!(
        condition(ServerAlertSubject::CustomChannels, &signals),
        None
    );
    signals.custom_channels = Some(vec![custom_channel("Pager", true, delivered.clone())]);
    assert_eq!(
        condition(ServerAlertSubject::CustomChannels, &signals),
        Some(ServerAlertCondition::Working)
    );
    let one = vec![
        custom_channel("Pager", false, delivered.clone()),
        custom_channel("Company app", true, failing(503)),
    ];
    assert_eq!(
        custom_channels_condition(&one),
        Some(ServerAlertCondition::Failing)
    );
    assert_eq!(
        custom_channels_text(true, "s", &one),
        (
            "Custom channel Company app of s stopped delivering pages".to_string(),
            "Custom channel Company app of s stopped delivering pages (HTTP 503). It pages everyone, so on-call pages may not reach people. See it in the Admin Dashboard, under Settings > Custom Channels.".to_string()
        )
    );
    // Those that page everyone first, the first two named and the rest counted.
    let three = vec![
        custom_channel("Ops hook", false, failing(500)),
        custom_channel("Company app", true, failing(503)),
        custom_channel(
            "Night bell",
            false,
            json!({"failingSince": "2026-12-16T10:00:00.000Z", "failure": "timeout"}),
        ),
    ];
    assert_eq!(
        custom_channels_text(true, "s", &three).1,
        "3 custom channels of s stopped delivering pages: Company app (HTTP 503), Ops hook (HTTP 500) and 1 more. See them in the Admin Dashboard, under Settings > Custom Channels."
    );
    assert_eq!(
        custom_channels_text(true, "s", &three[..2]).1,
        "2 custom channels of s stopped delivering pages: Company app (HTTP 503) and Ops hook (HTTP 500). See them in the Admin Dashboard, under Settings > Custom Channels."
    );
    assert_eq!(
        custom_channels_text(false, "s", &[]),
        (
            "Custom channels of s deliver pages again".to_string(),
            "Custom channels of s deliver pages again: none is failing.".to_string()
        )
    );
    // Not a channel of the server's own: failing at the first look, it is told once.
    assert_eq!(
        first_look(
            ServerAlertSubject::CustomChannels,
            ServerAlertCondition::Failing
        )
        .told,
        ServerAlertCondition::Working
    );
}

fn global_runner(
    id: u128,
    name: Option<&str>,
    silent_minutes: Option<i64>,
    is_marked: bool,
) -> Result<GlobalRunner, chrono::ParseError> {
    let now = at("2026-12-16T12:00:00.000Z")?;
    Ok(GlobalRunner {
        id: Uuid::from_u128(id),
        name: name.map(str::to_string),
        last_alive: silent_minutes.map(|minutes| now - Duration::minutes(minutes)),
        marked_offline_at: is_marked.then_some(now),
    })
}

#[test]
fn global_runners_are_told_from_their_offline_marks() -> TestResult {
    // None ever heartbeated: nothing to say, as nobody started one yet.
    assert_eq!(
        global_runners_outage(&[global_runner(1, Some("eu-west"), None, false)?]),
        None
    );
    let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
    assert_eq!(condition(ServerAlertSubject::GlobalRunners, &signals), None);

    // One heartbeats, one never did: working.
    signals.global_runners = global_runners_outage(&[
        global_runner(1, Some("eu-west"), Some(1), false)?,
        global_runner(2, Some("new"), None, true)?,
    ]);
    assert_eq!(
        signals
            .global_runners
            .as_ref()
            .map(|outage| outage.ran.len()),
        Some(1)
    );
    assert_eq!(
        condition(ServerAlertSubject::GlobalRunners, &signals),
        Some(ServerAlertCondition::Working)
    );

    // One marked offline while another heartbeats: told by name.
    let one = global_runners_outage(&[
        global_runner(1, Some("eu-west"), Some(30), true)?,
        global_runner(2, Some("us-east"), Some(1), false)?,
    ]);
    signals.global_runners = one.clone();
    assert_eq!(
        condition(ServerAlertSubject::GlobalRunners, &signals),
        Some(ServerAlertCondition::Failing)
    );
    assert_eq!(
        global_runners_text(true, "s", one.as_ref()),
        (
            "Global Runner eu-west of s is offline".to_string(),
            "Global Runner eu-west of s is offline: runbook steps run on the other global Runners. See OneUptime Health in the Admin Dashboard.".to_string()
        )
    );

    // Every one offline: counted, the one silent longest first; a name
    // that says Runner is said alone, and one with no name by its id.
    let all = global_runners_outage(&[
        global_runner(1, Some("Global Runner"), Some(10), true)?,
        global_runner(2, Some(" "), Some(60), true)?,
    ])
    .ok_or("outage")?;
    assert_eq!(all.offline[0].id, Uuid::from_u128(2));
    assert_eq!(global_runner_label(&all.offline[1]), "Global Runner");
    assert_eq!(
        global_runner_label(&all.offline[0]),
        format!("Global Runner {}", Uuid::from_u128(2))
    );
    assert_eq!(
        global_runners_text(true, "s", Some(&all)).1,
        "2 global Runners of s are offline: runbook steps that use global Runners wait and then fail. See OneUptime Health in the Admin Dashboard."
    );
    let alone = GlobalRunnersOutage {
        offline: all.offline[1..].to_vec(),
        ran: vec![all.offline[1].id],
    };
    assert_eq!(
        global_runners_text(true, "s", Some(&alone)).1,
        "Global Runner of s is offline: runbook steps that use global Runners wait and then fail. See OneUptime Health in the Admin Dashboard."
    );
    assert_eq!(
        global_runners_text(false, "s", Some(&all)),
        (
            "Global Runners of s heartbeat again".to_string(),
            "Global Runners of s heartbeat again: none is offline.".to_string()
        )
    );
    // Not a channel of the server's own: failing at the first look, it is told once.
    assert_eq!(
        first_look(
            ServerAlertSubject::GlobalRunners,
            ServerAlertCondition::Failing
        )
        .told,
        ServerAlertCondition::Working
    );
    Ok(())
}

fn teams_status(
    state: WorkspaceAppState,
    problems: &[WorkspaceAppProblem],
    last_worked_at: Option<&str>,
) -> WorkspaceAppStatus {
    WorkspaceAppStatus {
        app: WorkspaceApp::MicrosoftTeams,
        state,
        failures: problems
            .iter()
            .map(
                |problem| ou_notifications::workspace_app_health::WorkspaceAppFailure {
                    problem: *problem,
                    since: Some("2026-12-16T10:00:00.000Z".to_string()),
                    code: Some("AADSTS7000222".to_string()),
                    error: None,
                    setting: None,
                    app_id: None,
                },
            )
            .collect(),
        last_worked_at: last_worked_at.map(str::to_string),
        last_checked_at: None,
        check_problem: None,
    }
}

#[test]
fn the_teams_app_is_told_when_entra_refuses_it_after_it_worked() -> TestResult {
    let worked = Some("2026-12-14T10:00:00.000Z");
    let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
    // Not read: nothing to say.
    assert_eq!(
        condition(ServerAlertSubject::MicrosoftTeamsApp, &signals),
        None
    );
    // Not set up, not checked yet, set up in part, or never worked with
    // these settings: OneUptime Health's to say, not an outage.
    for status in [
        teams_status(WorkspaceAppState::NotSetUp, &[], None),
        teams_status(WorkspaceAppState::Untested, &[], worked),
        teams_status(
            WorkspaceAppState::Failing,
            &[WorkspaceAppProblem::SettingMissing],
            worked,
        ),
        teams_status(
            WorkspaceAppState::Failing,
            &[WorkspaceAppProblem::SecretExpired],
            None,
        ),
    ] {
        signals.microsoft_teams_app = Some(status);
        assert_eq!(
            condition(ServerAlertSubject::MicrosoftTeamsApp, &signals),
            None
        );
    }

    signals.microsoft_teams_app = Some(teams_status(WorkspaceAppState::Working, &[], worked));
    assert_eq!(
        condition(ServerAlertSubject::MicrosoftTeamsApp, &signals),
        Some(ServerAlertCondition::Working)
    );

    signals.microsoft_teams_app = Some(teams_status(
        WorkspaceAppState::Failing,
        &[WorkspaceAppProblem::SecretExpired],
        worked,
    ));
    assert_eq!(
        condition(ServerAlertSubject::MicrosoftTeamsApp, &signals),
        Some(ServerAlertCondition::Failing)
    );
    let now = at("2026-12-16T12:00:00.000Z")?;
    // It fails at the first look: told once, by push and to the
    // destinations, never as a channel only noted.
    let plan = plan(&signals, &SubjectStates::new(), &self_hosted(), now);
    let teams: Vec<&SubjectMessage> = plan
        .messages
        .iter()
        .filter(|message| message.subject == ServerAlertSubject::MicrosoftTeamsApp)
        .collect();
    assert_eq!(teams.len(), 1, "{:?}", plan.messages);
    assert_eq!(
        text(teams[0], "status.example.com", &signals, now),
        (
            "The Microsoft Teams app of status.example.com stopped working".to_string(),
            "The Microsoft Teams app of status.example.com stopped working: its client secret expired. See OneUptime Health in the Admin Dashboard.".to_string()
        )
    );

    // Entra's other refusals, in one sentence; one with no words of its own, none.
    signals.microsoft_teams_app = Some(teams_status(
        WorkspaceAppState::Failing,
        &[
            WorkspaceAppProblem::SettingMissing,
            WorkspaceAppProblem::TenantNotFound,
        ],
        worked,
    ));
    assert_eq!(
        text(teams[0], "s", &signals, now).1,
        "The Microsoft Teams app of s stopped working: Microsoft Entra ID refuses its sign-in. See OneUptime Health in the Admin Dashboard."
    );
    assert_eq!(
        workspace_app_text(WorkspaceApp::MicrosoftTeams, true, "s", None).1,
        "The Microsoft Teams app of s stopped working. See OneUptime Health in the Admin Dashboard."
    );
    assert_eq!(
        workspace_app_problem_words(WorkspaceAppProblem::BotRefused),
        Some("the Bot Framework refuses its bot")
    );
    assert_eq!(
        workspace_app_text(WorkspaceApp::Slack, true, "s", Some(&teams_status(
            WorkspaceAppState::Failing,
            &[WorkspaceAppProblem::SigningSecretRefused],
            worked,
        )))
        .1,
        "The Slack app of s stopped working: Slack's requests do not match its signing secret. See OneUptime Health in the Admin Dashboard."
    );

    // And back.
    let back = SubjectMessage {
        condition: ServerAlertCondition::Working,
        ..teams[0].clone()
    };
    assert_eq!(
        text(&back, "s", &signals, now),
        (
            "The Microsoft Teams app of s works again".to_string(),
            "The Microsoft Teams app of s works again.".to_string()
        )
    );
    Ok(())
}

#[test]
fn the_slack_app_is_told_when_slack_refuses_it_after_it_worked_and_when_it_works_again(
) -> TestResult {
    let worked = Some("2026-12-14T10:00:00.000Z");
    let slack = |state, problems: &[WorkspaceAppProblem], worked| WorkspaceAppStatus {
        app: WorkspaceApp::Slack,
        ..teams_status(state, problems, worked)
    };
    let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
    assert_eq!(condition(ServerAlertSubject::SlackApp, &signals), None);
    // Set up in part, or refused before it ever worked: not an outage.
    for status in [
        slack(WorkspaceAppState::NotSetUp, &[], None),
        slack(WorkspaceAppState::Untested, &[], None),
        slack(
            WorkspaceAppState::Failing,
            &[WorkspaceAppProblem::SettingMissing],
            worked,
        ),
        slack(
            WorkspaceAppState::Failing,
            &[WorkspaceAppProblem::SigningSecretRefused],
            None,
        ),
    ] {
        signals.slack_app = Some(status);
        assert_eq!(condition(ServerAlertSubject::SlackApp, &signals), None);
    }
    // The Teams app says nothing of Slack's.
    signals.microsoft_teams_app = Some(teams_status(
        WorkspaceAppState::Failing,
        &[WorkspaceAppProblem::SecretExpired],
        worked,
    ));
    signals.slack_app = Some(slack(WorkspaceAppState::Working, &[], worked));
    assert_eq!(
        condition(ServerAlertSubject::SlackApp, &signals),
        Some(ServerAlertCondition::Working)
    );

    signals.slack_app = Some(slack(
        WorkspaceAppState::Failing,
        &[WorkspaceAppProblem::ClientCredentialsRefused],
        worked,
    ));
    assert_eq!(
        condition(ServerAlertSubject::SlackApp, &signals),
        Some(ServerAlertCondition::Failing)
    );
    let now = at("2026-12-16T12:00:00.000Z")?;
    let plan = plan(&signals, &SubjectStates::new(), &self_hosted(), now);
    let told: Vec<&SubjectMessage> = plan
        .messages
        .iter()
        .filter(|message| message.subject == ServerAlertSubject::SlackApp)
        .collect();
    assert_eq!(told.len(), 1, "{:?}", plan.messages);
    assert_eq!(
        text(told[0], "status.example.com", &signals, now),
        (
            "The Slack app of status.example.com stopped working".to_string(),
            "The Slack app of status.example.com stopped working: Slack refuses its client ID or secret. See OneUptime Health in the Admin Dashboard.".to_string()
        )
    );
    let back = SubjectMessage {
        condition: ServerAlertCondition::Working,
        ..told[0].clone()
    };
    assert_eq!(
        text(&back, "s", &signals, now).1,
        "The Slack app of s works again."
    );
    // Told in Node's order: Slack, then Teams.
    let slack_at = SUBJECTS_TOLD
        .iter()
        .position(|subject| *subject == ServerAlertSubject::SlackApp);
    let teams_at = SUBJECTS_TOLD
        .iter()
        .position(|subject| *subject == ServerAlertSubject::MicrosoftTeamsApp);
    assert!(slack_at.is_some() && slack_at < teams_at);
    Ok(())
}

fn refusal(
    replica: &str,
    since: &str,
    is_refusing_now: bool,
    probes: u64,
) -> Result<ou_admin::probe_work_refusals::ProbeWorkRefusal, chrono::ParseError> {
    let since = at(since)?;
    Ok(ou_admin::probe_work_refusals::ProbeWorkRefusal {
        replica: replica.to_string(),
        since,
        last_refusing_at: since + Duration::minutes(5),
        is_refusing_now,
        asked: 40,
        refused: 36,
        probes,
    })
}

#[test]
fn app_replicas_refusing_probe_work_are_told_by_name_for_how_long_and_back() -> TestResult {
    let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
    // Valkey not read: nothing to say.
    assert_eq!(
        condition(ServerAlertSubject::ProbeWorkRefused, &signals),
        None
    );
    // No replica in an episode: working.
    signals.probe_work_refusals = Some(ProbeWorkRefusals {
        replicas: Vec::new(),
        replicas_reporting: 2,
    });
    assert_eq!(
        condition(ServerAlertSubject::ProbeWorkRefused, &signals),
        Some(ServerAlertCondition::Working)
    );
    // One in an episode it no longer refuses in: nothing new to say.
    signals.probe_work_refusals = Some(ProbeWorkRefusals {
        replicas: vec![refusal("app-1", "2026-12-16T10:00:00.000Z", false, 3)?],
        replicas_reporting: 2,
    });
    assert_eq!(
        condition(ServerAlertSubject::ProbeWorkRefused, &signals),
        None
    );

    // One refusing now: failing, by name, for how long, and how many probes.
    signals.probe_work_refusals = Some(ProbeWorkRefusals {
        replicas: vec![refusal("app-1", "2026-12-16T10:00:00.000Z", true, 3)?],
        replicas_reporting: 2,
    });
    assert_eq!(
        condition(ServerAlertSubject::ProbeWorkRefused, &signals),
        Some(ServerAlertCondition::Failing)
    );
    let now = at("2026-12-16T12:00:00.000Z")?;
    let plan = plan(&signals, &SubjectStates::new(), &self_hosted(), now);
    let told: Vec<&SubjectMessage> = plan
        .messages
        .iter()
        .filter(|message| message.subject == ServerAlertSubject::ProbeWorkRefused)
        .collect();
    assert_eq!(told.len(), 1, "{:?}", plan.messages);
    assert_eq!(
        text(told[0], "status.example.com", &signals, now),
        (
            "An App replica of status.example.com is not handing probes their work".to_string(),
            "App replica app-1 of status.example.com has answered most probe requests for work busy for 2 hours, refusing 3 probes their work: their monitors are checked late, or not at all. See OneUptime Health in the Admin Dashboard.".to_string()
        )
    );

    // Three refusing: two named, the rest counted, the most probes any refused.
    signals.probe_work_refusals = Some(ProbeWorkRefusals {
        replicas: vec![
            refusal("app-1", "2026-12-16T10:00:00.000Z", true, 1)?,
            refusal("app-2", "2026-12-16T11:00:00.000Z", true, 8)?,
            refusal("app-3", "2026-12-16T11:30:00.000Z", true, 0)?,
        ],
        replicas_reporting: 3,
    });
    assert_eq!(
        text(told[0], "s", &signals, now),
        (
            "3 App replicas of s are not handing probes their work".to_string(),
            "3 App replicas of s have answered most probe requests for work busy for 2 hours: app-1, app-2 and 1 more. They refused at least 8 probes their work: their monitors are checked late, or not at all. See OneUptime Health in the Admin Dashboard.".to_string()
        )
    );
    // Two refusing, none counted: both named.
    signals.probe_work_refusals = Some(ProbeWorkRefusals {
        replicas: vec![
            refusal("app-1", "2026-12-16T11:00:00.000Z", true, 0)?,
            refusal("app-2", "2026-12-16T11:30:00.000Z", true, 0)?,
        ],
        replicas_reporting: 2,
    });
    assert_eq!(
        text(told[0], "s", &signals, now).1,
        "2 App replicas of s have answered most probe requests for work busy for 1 hour: app-1 and app-2. So their monitors are checked late, or not at all. See OneUptime Health in the Admin Dashboard."
    );
    // And back.
    let back = SubjectMessage {
        condition: ServerAlertCondition::Working,
        ..told[0].clone()
    };
    assert_eq!(
        text(&back, "s", &signals, now),
        (
            "App replicas of s hand probes their work again".to_string(),
            "App replicas of s hand probes their work again: none answers most probe requests busy.".to_string()
        )
    );
    Ok(())
}

#[test]
fn the_teams_app_is_told_when_the_bot_framework_refuses_its_bot() {
    let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
    signals.microsoft_teams_app = Some(teams_status(
        WorkspaceAppState::Failing,
        &[WorkspaceAppProblem::BotRefused],
        Some("2026-12-14T10:00:00.000Z"),
    ));
    assert_eq!(
        condition(ServerAlertSubject::MicrosoftTeamsApp, &signals),
        Some(ServerAlertCondition::Failing)
    );
    assert_eq!(
        workspace_app_text(
            WorkspaceApp::MicrosoftTeams,
            true,
            "s",
            signals.microsoft_teams_app.as_ref()
        )
        .1,
        "The Microsoft Teams app of s stopped working: the Bot Framework refuses its bot. See OneUptime Health in the Admin Dashboard."
    );
}

#[test]
fn clickhouse_backpressure_is_told_while_its_marker_is_there() {
    let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
    assert_eq!(
        condition(ServerAlertSubject::ClickhouseBackpressure, &signals),
        None
    );
    signals.clickhouse_backpressure = Some(true);
    let message = |condition: ServerAlertCondition| SubjectMessage {
        subject: ServerAlertSubject::ClickhouseBackpressure,
        condition,
        channels: Vec::new(),
        is_reminder: false,
        since: None,
        about: None,
        is_gone: false,
    };
    assert_eq!(
        condition(ServerAlertSubject::ClickhouseBackpressure, &signals),
        Some(ServerAlertCondition::Failing)
    );
    let now = Utc::now();
    assert_eq!(
        text(&message(ServerAlertCondition::Failing), "s", &signals, now),
        (
            "ClickHouse on s is refusing telemetry inserts".to_string(),
            "ClickHouse on s is under insert backpressure and telemetry ingestion is paused. See OneUptime Health in the Admin Dashboard.".to_string()
        )
    );
    signals.clickhouse_backpressure = Some(false);
    assert_eq!(
        condition(ServerAlertSubject::ClickhouseBackpressure, &signals),
        Some(ServerAlertCondition::Working)
    );
    assert_eq!(
        text(&message(ServerAlertCondition::Working), "s", &signals, now),
        (
            "ClickHouse on s is accepting telemetry inserts again".to_string(),
            "ClickHouse on s is accepting telemetry inserts again and ingestion has resumed."
                .to_string()
        )
    );
}

#[test]
fn valkey_pressure_is_told_with_why() {
    let pressure = |reason: Option<&str>| ValkeyPressure {
        is_failing: reason.is_some(),
        reason: reason.map(str::to_string),
    };
    let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
    // Not read, or between the lines: nothing to say.
    assert_eq!(
        condition(ServerAlertSubject::ValkeyPressure, &signals),
        None
    );
    signals.valkey_pressure = Some(pressure(Some("memory is at 91% of its limit")));
    assert_eq!(
        condition(ServerAlertSubject::ValkeyPressure, &signals),
        Some(ServerAlertCondition::Failing)
    );
    assert_eq!(
        valkey_pressure_text(true, "s", signals.valkey_pressure.as_ref()),
        (
            "Valkey on s is under pressure".to_string(),
            "Valkey on s is under pressure (memory is at 91% of its limit), risking lost locks, counts and cached data. See OneUptime Health in the Admin Dashboard.".to_string()
        )
    );
    assert_eq!(
        valkey_pressure_text(true, "s", None).1,
        "Valkey on s is under memory or eviction pressure, risking lost locks, counts and cached data. See OneUptime Health in the Admin Dashboard."
    );
    signals.valkey_pressure = Some(pressure(None));
    assert_eq!(
        condition(ServerAlertSubject::ValkeyPressure, &signals),
        Some(ServerAlertCondition::Working)
    );
    assert_eq!(
        valkey_pressure_text(false, "s", signals.valkey_pressure.as_ref()),
        (
            "Valkey on s is healthy again".to_string(),
            "Valkey on s is back within its memory limit with noeviction configured.".to_string()
        )
    );
    // Not a channel of the server's own: failing at the first look, it is told once.
    assert_eq!(
        first_look(
            ServerAlertSubject::ValkeyPressure,
            ServerAlertCondition::Failing
        )
        .told,
        ServerAlertCondition::Working
    );
}

fn probes(
    disconnected: &[(u128, &str, i64, u64, u64)],
    reporting: &[(u128, &str)],
) -> Result<GlobalProbesDisconnected, chrono::ParseError> {
    let now = at("2026-12-16T12:00:00.000Z")?;
    Ok(GlobalProbesDisconnected {
        disconnected: disconnected
            .iter()
            .map(
                |(id, name, minutes, monitors, unchecked)| DisconnectedGlobalProbe {
                    id: Uuid::from_u128(*id),
                    name: name.to_string(),
                    last_alive: now - Duration::minutes(*minutes),
                    monitors: *monitors,
                    unchecked: *unchecked,
                },
            )
            .collect(),
        reporting: reporting
            .iter()
            .map(
                |(id, name)| ou_admin::global_probes_disconnected::ReportingGlobalProbe {
                    id: Uuid::from_u128(*id),
                    name: name.to_string(),
                },
            )
            .collect(),
    })
}

fn ids(ids: &[u128]) -> Vec<String> {
    ids.iter()
        .map(|id| Uuid::from_u128(*id).to_string())
        .collect()
}

#[test]
fn a_global_probe_that_stops_is_named_once() -> TestResult {
    // None reports: the globalProbes subject says more; nothing here.
    let none = probes(&[(1, "eu", 10, 2, 1)], &[])?;
    let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
    signals.global_probes_disconnected = Some(none);
    assert_eq!(
        condition(ServerAlertSubject::GlobalProbesDisconnected, &signals),
        None
    );
    // All report: working; one stopped while another reports: failing.
    let all = probes(&[], &[(1, "eu"), (2, "us")])?;
    assert_eq!(stopped_notice(&all, false, None).tell, None);
    let one = probes(&[(1, "eu", 10, 3, 1)], &[(2, "us")])?;
    signals.global_probes_disconnected = Some(one.clone());
    assert_eq!(
        condition(ServerAlertSubject::GlobalProbesDisconnected, &signals),
        Some(ServerAlertCondition::Failing)
    );
    assert_eq!(
        stopped_notice(&one, false, None),
        StoppedNotice {
            tell: Some(ids(&[1])),
            keep: Vec::new()
        }
    );
    // Named already: nothing new; another stops: only it is told.
    assert_eq!(
        stopped_notice(&one, true, Some(&ids(&[1]))),
        StoppedNotice {
            tell: None,
            keep: ids(&[1])
        }
    );
    let two = probes(&[(1, "eu", 70, 3, 1), (3, "ap", 5, 0, 0)], &[(2, "us")])?;
    assert_eq!(
        stopped_notice(&two, true, Some(&ids(&[1]))),
        StoppedNotice {
            tell: Some(ids(&[3])),
            keep: ids(&[1])
        }
    );
    // All back: those named that report again; one deleted since is not.
    let back = probes(&[], &[(1, "eu"), (2, "us")])?;
    assert_eq!(
        stopped_notice(&back, true, Some(&ids(&[1, 3]))),
        StoppedNotice {
            tell: Some(ids(&[1])),
            keep: ids(&[1, 3])
        }
    );
    let gone = probes(&[], &[(2, "us")])?;
    assert_eq!(
        stopped_notice(&gone, true, Some(&ids(&[3]))),
        StoppedNotice {
            tell: None,
            keep: ids(&[3])
        }
    );
    // Told failing by a release that named none: said again, unnamed.
    assert_eq!(
        stopped_notice(&back, true, None),
        StoppedNotice {
            tell: Some(Vec::new()),
            keep: Vec::new()
        }
    );
    Ok(())
}

#[test]
fn the_plan_names_each_stopped_probe_once_and_the_ones_back() -> TestResult {
    let now = at("2026-12-16T12:00:00.000Z")?;
    let settings = ServerAlertSettings::of(None, None, None, false, None);
    let signals_of = |facts: GlobalProbesDisconnected| {
        let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
        signals.global_probes_disconnected = Some(facts);
        signals
    };
    let subject = ServerAlertSubject::GlobalProbesDisconnected.name();
    let mut state = SubjectStates::new();
    state.insert(
        subject,
        SubjectState {
            told: ServerAlertCondition::Working,
            told_at: None,
            tried_at: None,
            about: None,
            since: None,
        },
    );
    // One stops: told, naming it.
    let one = signals_of(probes(&[(1, "eu", 10, 3, 1)], &[(2, "us")])?);
    let first = plan(&one, &state, &settings, now);
    assert_eq!(first.messages.len(), 1);
    assert_eq!(first.messages[0].about, Some(ids(&[1])));
    assert_eq!(
        text(&first.messages[0], "s", &one, now),
        (
            "Global probe eu of s stopped reporting".to_string(),
            "Global probe eu of s has not reported for 10 minutes. 1 monitor is checked by no other probe, and 2 are checked from fewer probes than set. See OneUptime Health in the Admin Dashboard.".to_string()
        )
    );
    let state = after_sending(&first.state, &first.messages[0], true, now);
    assert_eq!(
        state.get(subject).and_then(|told| told.about.clone()),
        Some(ids(&[1]))
    );

    // Within the hour, another stops: it waits for the hour.
    let two = signals_of(probes(
        &[(1, "eu", 40, 3, 1), (3, "ap", 5, 0, 0)],
        &[(2, "us")],
    )?);
    let soon = now + Duration::minutes(30);
    assert!(plan(&two, &state, &settings, soon).messages.is_empty());
    // An hour on: only the new one is named, and both are kept.
    let later = now + Duration::minutes(61);
    let second = plan(&two, &state, &settings, later);
    assert_eq!(second.messages.len(), 1);
    assert_eq!(second.messages[0].about, Some(ids(&[3])));
    assert_eq!(
        text(&second.messages[0], "s", &two, later).1,
        "Global probe ap of s has not reported for 1 hour. No monitor uses it. See OneUptime Health in the Admin Dashboard."
    );
    let state = after_sending(&second.state, &second.messages[0], true, later);
    assert_eq!(
        state.get(subject).and_then(|told| told.about.clone()),
        Some(ids(&[1, 3]))
    );

    // Both report again: the all-clear names them, on the next look.
    let back = signals_of(probes(&[], &[(1, "eu"), (2, "us"), (3, "ap")])?);
    let next = later + Duration::minutes(5);
    let third = plan(&back, &state, &settings, next);
    assert_eq!(third.messages.len(), 1);
    assert_eq!(third.messages[0].condition, ServerAlertCondition::Working);
    assert_eq!(
        text(&third.messages[0], "s", &back, next),
        (
            "2 global probes of s report again".to_string(),
            "2 global probes of s report again: eu and ap.".to_string()
        )
    );
    let state = after_sending(&third.state, &third.messages[0], true, next);
    assert_eq!(
        state.get(subject).map(|told| told.told),
        Some(ServerAlertCondition::Working)
    );

    // One that stopped and was deleted before it was back: over without a word, where no alert
    // destination has anything open about it.
    let mut failing = state.clone();
    failing.insert(
        subject,
        SubjectState {
            told: ServerAlertCondition::Failing,
            told_at: Some(iso(next)),
            tried_at: Some(iso(next)),
            about: Some(ids(&[9])),
            since: Some(iso(next)),
        },
    );
    let quiet = plan(
        &signals_of(probes(&[], &[(2, "us")])?),
        &failing,
        &settings,
        next,
    );
    assert!(quiet.messages.is_empty());
    assert!(quiet.has_state_changed);
    assert_eq!(
        quiet.state.get(subject).map(|told| told.told),
        Some(ServerAlertCondition::Working)
    );
    Ok(())
}

#[test]
fn several_stopped_probes_are_named_two_and_counted() -> TestResult {
    let now = at("2026-12-16T12:00:00.000Z")?;
    let facts = probes(
        &[(1, "eu", 30, 1, 0), (3, " ", 20, 0, 0), (4, "sa", 10, 0, 0)],
        &[(2, "us")],
    )?;
    let id3 = Uuid::from_u128(3).to_string();
    assert_eq!(
        global_probes_disconnected_text(true, "s", Some(&facts), &ids(&[1, 3, 4]), now),
        (
            "3 global probes of s stopped reporting".to_string(),
            format!("3 global probes of s stopped reporting: eu, {id3} and 1 more. Their monitors are checked from fewer probes than set. See OneUptime Health in the Admin Dashboard.")
        )
    );
    assert_eq!(
        global_probes_disconnected_text(true, "s", Some(&facts), &[], now).1,
        "A global probe of s stopped reporting while another still reports. See OneUptime Health in the Admin Dashboard."
    );
    assert_eq!(
        global_probes_disconnected_text(false, "s", Some(&facts), &ids(&[2]), now),
        (
            "Global probe us of s reports again".to_string(),
            "Global probe us of s reports again.".to_string()
        )
    );
    assert_eq!(
        global_probes_disconnected_text(false, "s", Some(&facts), &[], now).0,
        "Global probes of s all report again"
    );
    // Not a channel of the server's own: failing at the first look, it is told once.
    assert_eq!(
        first_look(
            ServerAlertSubject::GlobalProbesDisconnected,
            ServerAlertCondition::Failing
        )
        .told,
        ServerAlertCondition::Working
    );
    Ok(())
}

fn behind(
    id: u128,
    name: &str,
    work: &'static str,
    minutes: i64,
    by_minutes: Option<i64>,
) -> Result<GlobalProbeBehind, chrono::ParseError> {
    let now = at("2026-12-16T12:00:00.000Z")?;
    Ok(GlobalProbeBehind {
        id: Uuid::from_u128(id),
        name: name.to_string(),
        since: now - Duration::minutes(minutes),
        work,
        behind_by_ms: by_minutes.map(|minutes| minutes * 60 * 1000),
    })
}

#[test]
fn a_global_probe_behind_is_told_by_what_it_is_behind_on() -> TestResult {
    use crate::probe_behind::BEHIND_ON_MONITOR_CHECKS as CHECKS;
    let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
    signals.global_probes_behind = Some(Vec::new());
    // No global probe, or none reporting: nothing behind to say.
    assert_eq!(
        condition(ServerAlertSubject::GlobalProbesBehind, &signals),
        None
    );
    signals.global_probes = Some(GlobalProbesCount {
        total: 3,
        reporting: 0,
    });
    assert_eq!(
        condition(ServerAlertSubject::GlobalProbesBehind, &signals),
        None
    );
    signals.global_probes = Some(GlobalProbesCount {
        total: 3,
        reporting: 2,
    });
    assert_eq!(
        condition(ServerAlertSubject::GlobalProbesBehind, &signals),
        Some(ServerAlertCondition::Working)
    );
    let one = vec![
        behind(1, "eu", CHECKS, 10, Some(5))?,
        behind(1, "eu", BEHIND_ON_DEVICE_POLLS, 8, None)?,
    ];
    signals.global_probes_behind = Some(one.clone());
    assert_eq!(
        condition(ServerAlertSubject::GlobalProbesBehind, &signals),
        Some(ServerAlertCondition::Failing)
    );
    assert_eq!(
        global_probes_behind_text(true, "s", signals.global_probes, &one),
        (
            "Global probe eu of s is behind".to_string(),
            "Global probe eu of s is behind: its monitors and devices are checked less often than set. See OneUptime Health in the Admin Dashboard.".to_string()
        )
    );
    assert_eq!(
        global_probes_behind_text(true, "s", None, &one[1..]).1,
        "Global probe eu of s is behind: its network devices are polled less often than set. See OneUptime Health in the Admin Dashboard."
    );
    let two = vec![
        behind(1, "eu", CHECKS, 10, None)?,
        behind(2, " ", CHECKS, 10, None)?,
    ];
    assert_eq!(
        global_probes_behind_text(true, "s", None, &two),
        (
            "2 global probes of s are behind".to_string(),
            "2 global probes of s are behind: eu, A global probe. What they check is checked less often than set. See OneUptime Health in the Admin Dashboard.".to_string()
        )
    );
    assert_eq!(
        global_probes_behind_text(false, "s", signals.global_probes, &[]).1,
        "Global probes of s keep up again: none that reports is behind. 1 of 3 does not report."
    );
    assert_eq!(
        global_probes_behind_text(
            false,
            "s",
            Some(GlobalProbesCount {
                total: 2,
                reporting: 2
            }),
            &[]
        )
        .1,
        "Global probes of s keep up again: none is behind."
    );
    Ok(())
}

#[test]
fn the_alarm_says_minutes_on_which_probes_are_behind_and_who_is_told() -> TestResult {
    use crate::probe_behind::BEHIND_ON_MONITOR_CHECKS as CHECKS;
    let now = at("2026-12-16T12:00:00.000Z")?;
    // Behind for less than five minutes: no alarm.
    assert_eq!(
        global_probes_behind_alarm(&[behind(1, "eu", CHECKS, 4, None)?], &[], now),
        None
    );
    let entries = vec![
        behind(1, "eu", CHECKS, 30, Some(660))?,
        behind(1, "eu", BEHIND_ON_DEVICE_POLLS, 10, None)?,
    ];
    assert_eq!(
        global_probes_behind_alarm(&entries, &[ServerAlertChannel::Push, ServerAlertChannel::MasterAdmins], now),
        Some("a global probe has been behind for 5 minutes or more: eu on monitor checks since 2026-12-16T11:30:00.000Z, behind by 11 hours; eu on network device polls since 2026-12-16T11:50:00.000Z. Their checks wait more than a minute past their time, so they run less often than set, or not at all. OneUptime Health in the Admin Dashboard lists them, and /metrics/probe-scheduling shows how the App replicas hand out probe work. Master admins are told by push, their own email when nothing else takes it (Outage Notifications).".to_string())
    );
    let two = vec![
        behind(1, "eu", CHECKS, 30, None)?,
        behind(2, "us", CHECKS, 6, None)?,
    ];
    assert!(global_probes_behind_alarm(&two, &[], now).is_some_and(|text| text
        .starts_with("2 global probes have been behind for 5 minutes or more: eu on monitor checks")
        && text.ends_with("No master admin is told: no Outage Notifications channel can carry it. Turn one on in the Admin Dashboard, under Settings > Emails.")));
    Ok(())
}

#[test]
fn the_state_reads_and_writes_as_node_keeps_it() {
    let stored = json!({
        "email": {"told": "failing", "toldAt": "2026-12-01T00:00:00.000Z", "triedAt": "2026-12-01T00:00:00.000Z", "since": "2026-11-30T00:00:00.000Z"},
        "sms": {"told": "nope"},
        "healthFindings": {"told": "failing", "toldAt": null},
        "findings": {},
    });
    let state = read_subject_states(Some(&stored));
    assert_eq!(state.keys().copied().collect::<Vec<_>>(), vec!["email"]);
    let email = state.get("email").cloned();
    assert_eq!(
        email.as_ref().map(subject_state_json),
        Some(
            json!({"told": "failing", "toldAt": "2026-12-01T00:00:00.000Z", "triedAt": "2026-12-01T00:00:00.000Z", "since": "2026-11-30T00:00:00.000Z"})
        )
    );
}

#[test]
fn a_capacity_email_speaks_for_the_subject_while_it_is_on() -> TestResult {
    let now = at("2026-12-16T12:00:00.000Z")?;
    let active = ("NotificationActive".to_string(), None, now);
    assert!(is_told_by(
        Some(&active),
        ServerAlertCondition::Failing,
        now
    ));
    let resolved = (
        "Resolved".to_string(),
        Some(json!({"resolvedEmailDelivered": true})),
        now - Duration::minutes(30),
    );
    assert!(is_told_by(
        Some(&resolved),
        ServerAlertCondition::Working,
        now
    ));
    assert!(!is_told_by(
        Some(&resolved),
        ServerAlertCondition::Failing,
        now
    ));
    assert!(!is_told_by(
        Some(&resolved),
        ServerAlertCondition::Working,
        now + Duration::hours(1)
    ));
    assert!(!is_told_by(None, ServerAlertCondition::Failing, now));
    Ok(())
}

fn script_run(
    at: DateTime<Utc>,
    succeeded: bool,
) -> ou_admin::server_setup_backups::BackupScriptRun {
    ou_admin::server_setup_backups::BackupScriptRun {
        at,
        succeeded,
        clickhouse: None,
        is_refused_for_room: false,
        offsite: None,
        restore_checks: None,
        is_kubernetes: false,
        is_told_with_node: false,
    }
}

fn scripted(run: ou_admin::server_setup_backups::BackupScriptRun) -> BackupFacts {
    BackupFacts {
        last_script_backup: Some(run),
        ..BackupFacts::default()
    }
}

fn backups_text_of(
    is_failing: bool,
    signal: Option<&BackupsSignal>,
    now: DateTime<Utc>,
) -> (String, String) {
    backups_text(is_failing, "status.example.com", signal, now)
}

/// What is said of the backups: a run that failed is
/// failing in the step's words; a week without one, stopped, for how
/// long; one made, or a master admin's word, works again; never set up,
/// or a failed backup the server made itself, says nothing.
#[test]
fn backups_that_fail_or_stop_are_told_in_the_steps_words_and_back_again() -> TestResult {
    let now = at("2026-12-16T12:00:00.000Z")?;
    let failed = backups_signal(&scripted(script_run(now - Duration::hours(3), false)), now);
    assert_eq!(
        failed,
        Some(BackupsSignal {
            is_set_up: true,
            is_failing: true,
            is_stale: false,
            reason: Some(ou_admin::server_setup_backups::words::SCRIPT_FAILED.to_string()),
            last_backup_at: Some(now - Duration::hours(3)),
            is_confirmed: false,
            schedule_stop: None,
        })
    );
    assert_eq!(
        backups_text_of(true, failed.as_ref(), now),
        (
            "Backups of status.example.com are failing".to_string(),
            "On status.example.com: npm run backup did not finish a backup. Run it on the server to see why. See Server Setup in the Admin Dashboard.".to_string()
        )
    );
    let no_room = backups_signal(
        &scripted(ou_admin::server_setup_backups::BackupScriptRun {
            is_refused_for_room: true,
            ..script_run(now - Duration::hours(3), false)
        }),
        now,
    );
    assert_eq!(
        no_room.and_then(|signal| signal.reason).as_deref(),
        Some(ou_admin::server_setup_backups::words::SCRIPT_NO_ROOM)
    );

    let stale = backups_signal(&scripted(script_run(now - Duration::days(8), true)), now);
    assert_eq!(
        stale
            .as_ref()
            .map(|signal| (signal.is_failing, signal.is_stale, signal.schedule_stop)),
        Some((true, true, None))
    );
    assert_eq!(
        backups_text_of(true, stale.as_ref(), now),
        (
            "Backups of status.example.com stopped".to_string(),
            "Nothing has backed up status.example.com for 8 days: its last backup is more than 7 days old. See Server Setup in the Admin Dashboard.".to_string()
        )
    );
    // A Kubernetes install's, that say nothing since 18.8.0 changed their command (#18753).
    let silent = ou_admin::server_setup_backups::BackupScriptRun {
        is_kubernetes: true,
        is_told_with_node: true,
        ..script_run(now - Duration::days(8), true)
    };
    let silent = backups_signal(&scripted(silent), now);
    assert_eq!(
        backups_text_of(true, silent.as_ref(), now),
        (
            "Backups of status.example.com stopped reporting".to_string(),
            "OneUptime has heard of no backup of status.example.com for 8 days. From OneUptime 18.8 on, your backups report with another command: in your backup jobs and in Velero's hook, change node scripts/backup-check-in.js to oneuptime backup-check-in. See Server Setup in the Admin Dashboard.".to_string()
        )
    );

    let done = backups_signal(&scripted(script_run(now - Duration::hours(2), true)), now);
    assert_eq!(done.as_ref().map(|signal| signal.is_failing), Some(false));
    assert_eq!(
        backups_text_of(false, done.as_ref(), now),
        (
            "Backups of status.example.com work again".to_string(),
            "A backup of status.example.com finished 2 hours ago.".to_string()
        )
    );
    let confirmed = backups_signal(
        &BackupFacts {
            confirmed_at: Some(now - Duration::hours(1)),
            ..scripted(script_run(now - Duration::hours(48), false))
        },
        now,
    );
    assert_eq!(
        confirmed
            .as_ref()
            .map(|signal| (signal.is_failing, signal.is_confirmed)),
        Some((false, true))
    );
    assert_eq!(
        backups_text_of(false, confirmed.as_ref(), now).1,
        "A master admin confirmed status.example.com is backed up."
    );

    // Never set up: the step's warning is enough.
    let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
    signals.backups = backups_signal(&BackupFacts::default(), now);
    assert_eq!(
        signals.backups.as_ref().map(|signal| signal.is_set_up),
        Some(false)
    );
    assert_eq!(condition(ServerAlertSubject::Backups, &signals), None);
    // A failed backup the server made is its own BackupNotifications' to email.
    let scheduled = |succeeded: bool| BackupFacts {
        last_backup: Some(ou_admin::server_setup_backups::LastBackup {
            succeeded,
            finished_at: Some(now - Duration::hours(1)),
            error: (!succeeded).then(|| "pg_dump: connection refused".to_string()),
        }),
        has_scheduled_backups: true,
        ..BackupFacts::default()
    };
    assert_eq!(backups_signal(&scheduled(false), now), None);
    assert_eq!(
        backups_signal(&scheduled(true), now).map(|signal| signal.is_failing),
        Some(false)
    );
    Ok(())
}

fn scheduled_backup(
    now: DateTime<Utc>,
    hours_ago: i64,
    is_enabled: bool,
    is_licensed: bool,
    next_backup_at: Option<DateTime<Utc>>,
) -> BackupFacts {
    BackupFacts {
        last_backup: Some(ou_admin::server_setup_backups::LastBackup {
            succeeded: true,
            finished_at: Some(now - Duration::hours(hours_ago)),
            error: None,
        }),
        schedule: Some(ou_admin::server_setup_backups::BackupSchedule {
            is_enabled,
            frequency: ou_admin::server_setup_backups::BackupFrequency::Daily,
            next_backup_at,
            is_licensed,
        }),
        has_scheduled_backups: true,
        ..BackupFacts::default()
    }
}

/// Scheduled backups that stopped say why (#13089): the license, a
/// master admin turning them off, or none for longer than the schedule
/// allows; for how long since the last one, when that is known.
#[test]
fn scheduled_backups_that_stopped_say_why() -> TestResult {
    let now = at("2026-12-16T12:00:00.000Z")?;
    for (facts, stop, body) in [
        (
            scheduled_backup(now, 3, true, false, None),
            BackupScheduleStop::Unlicensed,
            "Scheduled backups of status.example.com stopped: the license no longer includes backups. The last one finished 3 hours ago. See Server Setup in the Admin Dashboard.",
        ),
        (
            scheduled_backup(now, 3, false, true, None),
            BackupScheduleStop::TurnedOff,
            "Scheduled backups of status.example.com were turned off. The last one finished 3 hours ago. See Server Setup in the Admin Dashboard.",
        ),
        (
            scheduled_backup(now, 50, true, true, None),
            BackupScheduleStop::Late,
            "The last scheduled backup of status.example.com finished 2 days ago, longer ago than its schedule allows. See Server Setup in the Admin Dashboard.",
        ),
    ] {
        let signal = backups_signal(&facts, now);
        assert_eq!(
            signal.as_ref().map(|signal| (signal.is_failing, signal.is_stale, signal.schedule_stop)),
            Some((true, true, Some(stop)))
        );
        assert_eq!(
            backups_text_of(true, signal.as_ref(), now),
            ("Backups of status.example.com stopped".to_string(), body.to_string())
        );
    }
    // Late with no finish known: never for how long.
    let mut unknown = scheduled_backup(now, 0, true, true, Some(now - Duration::hours(30)));
    if let Some(last) = unknown.last_backup.as_mut() {
        last.finished_at = None;
    }
    let signal = backups_signal(&unknown, now);
    assert_eq!(
        signal.as_ref().and_then(|signal| signal.schedule_stop),
        Some(BackupScheduleStop::Late)
    );
    assert_eq!(
        signal.as_ref().and_then(|signal| signal.last_backup_at),
        None
    );
    let signal = signal.ok_or("judged")?;
    for (stop, body) in [
        (
            BackupScheduleStop::Late,
            "Scheduled backups of status.example.com are late: none ran when its schedule said. See Server Setup in the Admin Dashboard.",
        ),
        (
            BackupScheduleStop::TurnedOff,
            "Scheduled backups of status.example.com were turned off. See Server Setup in the Admin Dashboard.",
        ),
        (
            BackupScheduleStop::Unlicensed,
            "Scheduled backups of status.example.com stopped: the license no longer includes backups. See Server Setup in the Admin Dashboard.",
        ),
    ] {
        let stopped = BackupsSignal {
            schedule_stop: Some(stop),
            ..signal.clone()
        };
        assert_eq!(backups_text_of(true, Some(&stopped), now).1, body);
    }
    // On time: working, and no stop named.
    let on_time = backups_signal(
        &scheduled_backup(now, 3, true, true, Some(now + Duration::hours(21))),
        now,
    );
    assert_eq!(
        on_time.map(|signal| (signal.is_failing, signal.schedule_stop)),
        Some((false, None))
    );
    // A master admin's word after they stopped: working again.
    let confirmed = backups_signal(
        &BackupFacts {
            confirmed_at: Some(now - Duration::hours(1)),
            ..scheduled_backup(now, 3, false, true, None)
        },
        now,
    );
    assert_eq!(
        confirmed.map(|signal| (signal.is_confirmed, signal.schedule_stop)),
        Some((true, None))
    );
    Ok(())
}

/// Backups that stop are told once, and again a day on while they stay
/// stopped - but scheduled backups a master admin turned off, which are
/// told once (#13089).
#[test]
fn backups_turned_off_are_told_once_and_any_other_stop_again_a_day_on() -> TestResult {
    let now = at("2026-12-16T12:00:00.000Z")?;
    // The newest backup finished 50 hours ago: late for a daily schedule.
    for (stop, facts) in [
        (
            Some(BackupScheduleStop::TurnedOff),
            scheduled_backup(now, 50, false, true, None),
        ),
        (
            Some(BackupScheduleStop::Unlicensed),
            scheduled_backup(now, 50, true, false, None),
        ),
        (
            Some(BackupScheduleStop::Late),
            scheduled_backup(now, 50, true, true, None),
        ),
        // No schedule: more than a week since npm run backup last ran.
        (None, scripted(script_run(now - Duration::days(8), true))),
    ] {
        let signals_at = |at: DateTime<Utc>| {
            let mut signals = SubjectSignals::of_sending(ServerSendingStates::default());
            signals.backups = backups_signal(&facts, at);
            signals
        };
        let working: SubjectStates = [(
            ServerAlertSubject::Backups.name(),
            SubjectState {
                told: ServerAlertCondition::Working,
                told_at: Some(iso(now - Duration::days(7))),
                tried_at: Some(iso(now - Duration::days(7))),
                about: None,
                since: None,
            },
        )]
        .into_iter()
        .collect();
        let told = plan_at(&signals_at(now), &working, now);
        let messages: Vec<&SubjectMessage> = told
            .messages
            .iter()
            .filter(|message| message.subject == ServerAlertSubject::Backups)
            .collect();
        assert_eq!(messages.len(), 1, "{stop:?}");
        assert_eq!(messages[0].condition, ServerAlertCondition::Failing);
        assert!(!messages[0].is_reminder);
        assert_eq!(
            signals_at(now)
                .backups
                .and_then(|signal| signal.schedule_stop),
            stop
        );
        let after = after_sending(&told.state, messages[0], true, now);
        let backups_at = |hours: i64| {
            let later = now + Duration::hours(hours);
            plan_at(&signals_at(later), &after, later)
                .messages
                .into_iter()
                .filter(|message| message.subject == ServerAlertSubject::Backups)
                .collect::<Vec<_>>()
        };
        assert!(backups_at(6).is_empty());
        if stop == Some(BackupScheduleStop::TurnedOff) {
            assert!(backups_at(24).is_empty());
            assert!(backups_at(24 * 7).is_empty());
        } else {
            let reminder = backups_at(24);
            assert_eq!(reminder.len(), 1);
            assert!(reminder[0].is_reminder);
            assert_eq!(
                reminder[0].since.as_deref(),
                Some("2026-12-16T12:00:00.000Z")
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn live_subject_signals_wording_fallbacks_and_capacity_email_coverage() -> TestResult {
    // 1. Wording fallbacks when optional signals are None or have specific queues/digits.
    let (bt_ok, _) = background_work_text(false, "srv", None);
    assert!(bt_ok.contains("runs again"));
    let (_, bt_late1) = background_work_text(
        true,
        "srv",
        Some(&BackgroundWorkSignal {
            is_failing: true,
            without_workers: Vec::new(),
            overdue: Some(("Worker".into(), 1)),
        }),
    );
    assert!(bt_late1.contains("1 scheduled job"));
    let (_, bt_notif) = background_work_text(
        true,
        "srv",
        Some(&BackgroundWorkSignal {
            is_failing: true,
            without_workers: vec![NOTIFICATIONS_QUEUE.into()],
            overdue: None,
        }),
    );
    assert!(bt_notif.contains("subscriber notifications wait"));
    let (_, bt_other) = background_work_text(
        true,
        "srv",
        Some(&BackgroundWorkSignal {
            is_failing: true,
            without_workers: vec!["Custom".into()],
            overdue: None,
        }),
    );
    assert!(bt_other.contains("their jobs wait"));
    let (_, bt_empty) = background_work_text(true, "srv", None);
    assert!(bt_empty.contains("No server takes OneUptime's background jobs"));

    let (_, pg_none) = postgres_connections_text(true, "srv", None);
    assert!(pg_none.contains("max_connections"));
    let (_, pg_ok) = postgres_connections_text(false, "srv", None);
    assert!(pg_ok.contains("safe limits"));

    let (_, ch_none_fail) = clickhouse_disk_text(true, "srv", None);
    assert!(ch_none_fail.contains("almost full"));
    let (_, ch_none_ok) = clickhouse_disk_text(false, "srv", None);
    assert!(ch_none_ok.contains("no longer almost full"));

    // 2. Live PG capacity email coverage & signal readers.
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let now = Utc::now();
    assert!(
        !is_told_by_capacity_email(
            &pool,
            ServerAlertSubject::Email,
            ServerAlertCondition::Failing,
            now
        )
        .await
    );
    assert!(
        !is_told_by_capacity_email(
            &pool,
            ServerAlertSubject::ClickhouseDisk,
            ServerAlertCondition::Failing,
            now
        )
        .await
    );
    crate::test_helpers::seed_row(
        &pool,
        "",
        "InstanceHealthLog",
        json!({
            "eventType": "ClickHouseCapacityNotification",
            "status": "NotificationActive",
            "message": "ClickHouse disk near capacity",
            "metadata": {},
            "createdAt": now.to_rfc3339()
        }),
    )
    .await?;
    assert!(
        is_told_by_capacity_email(
            &pool,
            ServerAlertSubject::ClickhouseDisk,
            ServerAlertCondition::Failing,
            now
        )
        .await
    );
    // Postgres connection usage reader against live PG.
    let _ = read_postgres_connections(&pool).await;
    Ok(())
}

#[test]
fn wording_covers_all_subjects_reminders_channels_backups_replicas_and_twilio_codes() {
    let now = Utc::now();
    let empty_sig = SubjectSignals::of_sending(ServerSendingStates::default());

    // text() across Email, ClickhouseDisk, ClickhouseBackpressure, GlobalProbes & reminder without since
    for (subject, condition, is_reminder) in [
        (
            ServerAlertSubject::ClickhouseBackpressure,
            ServerAlertCondition::Failing,
            false,
        ),
        (
            ServerAlertSubject::ClickhouseBackpressure,
            ServerAlertCondition::Working,
            false,
        ),
        (
            ServerAlertSubject::ClickhouseDisk,
            ServerAlertCondition::Failing,
            false,
        ),
        (
            ServerAlertSubject::Email,
            ServerAlertCondition::Failing,
            false,
        ),
        (
            ServerAlertSubject::Email,
            ServerAlertCondition::Working,
            false,
        ),
        (
            ServerAlertSubject::GlobalProbes,
            ServerAlertCondition::Failing,
            true,
        ),
        (
            ServerAlertSubject::GlobalProbes,
            ServerAlertCondition::Working,
            false,
        ),
    ] {
        let msg = SubjectMessage {
            subject,
            condition,
            is_reminder,
            about: None,
            since: None,
            channels: Vec::new(),
            is_gone: false,
        };
        let (title, body) = text(&msg, "srv.test", &empty_sig, now);
        assert!(!title.is_empty() && !body.is_empty());
        if is_reminder {
            assert!(title.starts_with("Still: "));
        }
    }

    // channel_text across Sms, Call, WhatsApp, Telegram, Push (failing without since & working)
    for subj in [
        ServerAlertSubject::Sms,
        ServerAlertSubject::Call,
        ServerAlertSubject::WhatsApp,
        ServerAlertSubject::Telegram,
        ServerAlertSubject::Push,
    ] {
        let (tf, bf) = channel_text(subj, true, "srv", None, now);
        assert!(tf.contains("stopped working"));
        assert!(!bf.is_empty());
        let (tw, bw) = channel_text(subj, false, "srv", None, now);
        assert!(tw.contains("again") && bw.contains("again"));
    }

    // custom_channels_text: 0 failing, 1 failing without reason & !pages_everyone, 2 failing (one without reason)
    let (_, cc0) = custom_channels_text(true, "srv", &[]);
    assert!(cc0.contains("A custom channel"));
    let (_, cc1) = custom_channels_text(
        true,
        "srv",
        &[CustomChannelFact {
            id: "c1".into(),
            name: "Ops".into(),
            failing_since: Some(now),
            last_delivered_at: None,
            reason: None,
            pages_everyone: false,
        }],
    );
    assert!(cc1.contains("Pages through it do not arrive."));
    let (_, cc2) = custom_channels_text(
        true,
        "srv",
        &[
            CustomChannelFact {
                id: "c1".into(),
                name: "A".into(),
                failing_since: Some(now),
                last_delivered_at: None,
                reason: None,
                pages_everyone: false,
            },
            CustomChannelFact {
                id: "c2".into(),
                name: "B".into(),
                failing_since: Some(now),
                last_delivered_at: None,
                reason: Some("HTTP 503".into()),
                pages_everyone: true,
            },
        ],
    );
    assert!(cc2.contains("B (HTTP 503) and A"));

    // workspace_app_problem_words all arms
    assert_eq!(
        workspace_app_problem_words(WorkspaceAppProblem::SettingMissing),
        None
    );
    for p in [
        WorkspaceAppProblem::SigningSecretRefused,
        WorkspaceAppProblem::ClientCredentialsRefused,
        WorkspaceAppProblem::SecretExpired,
        WorkspaceAppProblem::SecretInvalid,
        WorkspaceAppProblem::AppNotFound,
        WorkspaceAppProblem::TenantNotFound,
        WorkspaceAppProblem::AppDisabled,
        WorkspaceAppProblem::SignInRefused,
        WorkspaceAppProblem::BotRefused,
        WorkspaceAppProblem::BotAppIdMismatch,
        WorkspaceAppProblem::BotCloudMismatch,
    ] {
        assert!(workspace_app_problem_words(p).is_some());
    }

    // backups_text edge arms (working without ago, Late without ago, stale without ago, failing without reason)
    let (_, bk_ok) = backups_text(false, "srv", None, now);
    assert!(bk_ok.contains("backed up again"));
    let (_, bk_late_none) = backups_text(
        true,
        "srv",
        Some(&BackupsSignal {
            is_set_up: true,
            is_failing: true,
            is_stale: true,
            is_confirmed: false,
            last_backup_at: None,
            reason: None,
            schedule_stop: Some(BackupScheduleStop::Late),
        }),
        now,
    );
    assert!(bk_late_none.contains("none ran when its schedule said"));
    let (_, bk_stale_none) = backups_text(
        true,
        "srv",
        Some(&BackupsSignal {
            is_set_up: true,
            is_failing: true,
            is_stale: true,
            is_confirmed: false,
            last_backup_at: None,
            reason: None,
            schedule_stop: None,
        }),
        now,
    );
    assert!(bk_stale_none.contains("Nothing has backed up srv for more than"));
    let (_, bk_fail_none) = backups_text(true, "srv", None, now);
    assert!(bk_fail_none.contains("the last backup did not finish"));

    // probe_work_refused_text: 0/1 empty-name replica with 0 probes, and 2 replicas with 0 probes
    let (_, pr0) = probe_work_refused_text(true, "srv", None, now);
    assert!(pr0.contains("An App replica of srv"));
    let two_rep = ProbeWorkRefusals {
        replicas: vec![
            ou_admin::probe_work_refusals::ProbeWorkRefusal {
                replica: "app-1".into(),
                since: now,
                last_refusing_at: now,
                is_refusing_now: true,
                asked: 10,
                refused: 8,
                probes: 0,
            },
            ou_admin::probe_work_refusals::ProbeWorkRefusal {
                replica: "app-2".into(),
                since: now,
                last_refusing_at: now,
                is_refusing_now: true,
                asked: 10,
                refused: 8,
                probes: 0,
            },
        ],
        replicas_reporting: 2,
    };
    let (_, pr2) = probe_work_refused_text(true, "srv", Some(&two_rep), now);
    assert!(pr2.contains("app-1 and app-2. So "));

    // valkey_pressure_text None signal + global_runner_label (unnamed & already containing "Runner")
    let (_, vp_none) = valkey_pressure_text(true, "srv", None);
    assert!(vp_none.contains("memory or eviction pressure"));
    let runner_id = Uuid::new_v4();
    assert_eq!(
        global_runner_label(&GlobalRunner {
            id: runner_id,
            name: Some("  ".into()),
            last_alive: None,
            marked_offline_at: None,
        }),
        format!("Global Runner {runner_id}")
    );
    assert_eq!(
        global_runner_label(&GlobalRunner {
            id: runner_id,
            name: Some("EU Runner 1".into()),
            last_alive: None,
            marked_offline_at: None,
        }),
        "EU Runner 1"
    );

    // twilio_code_words edge cases (4-digit, leading 0, trailing alnum, unknown 5-digit)
    assert_eq!(twilio_code_words(Some("Twilio error 1234")), None);
    assert_eq!(twilio_code_words(Some("Twilio error 01234")), None);
    assert_eq!(twilio_code_words(Some("Twilio error 21211x")), None);
    assert_eq!(
        twilio_code_words(Some("Twilio error 99999 failed")).as_deref(),
        Some("Twilio error 99999.")
    );

    // clickhouse_disk_text with signal failing & working + capacity_event_of all arms
    let disk_sig = ClickhouseDiskSignal {
        host: "ch-1".into(),
        disk_name: "default".into(),
        percent: 94.7,
        critical_percent: 90.0,
        is_failing: true,
    };
    assert!(clickhouse_disk_text(true, "srv", Some(&disk_sig))
        .1
        .contains("94% full"));
    assert!(clickhouse_disk_text(false, "srv", Some(&disk_sig))
        .1
        .contains("no longer almost full"));
    assert_eq!(
        capacity_event_of(ServerAlertSubject::ValkeyPressure),
        Some("ValkeyCapacityNotification")
    );
    assert_eq!(
        capacity_event_of(ServerAlertSubject::PostgresConnections),
        Some("PostgresConnectionCapacityNotification")
    );
}

#[tokio::test]
async fn read_subject_signals_degrades_gracefully_when_pg_and_ch_are_unreachable(
) -> Result<(), Box<dyn std::error::Error>> {
    let bad_pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(80))
        .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;
    let bad_ch = crate::test_helpers::unreachable_ch_client()?;
    let mut env = ou_config::EnvSource::new();
    env.set("SERVER_PRODUCTS", "monitors,on-call,runbooks");
    let features = ou_db_pg::enterprise_features::CommunityEditionFeatures;
    let sig = read_subject_signals(
        &bad_pool,
        Some(&bad_ch),
        &LocalCacheBackend::new(10),
        None,
        &env,
        &features,
        ServerSendingStates::default(),
        Utc::now(),
    )
    .await;
    assert!(sig.global_probes.is_none());
    assert!(sig.global_runners.is_none());
    assert!(sig.clickhouse_disk.is_none());
    assert!(sig.backups.is_none());
    assert!(read_valkey_pressure(None, &env).await.is_none());
    Ok(())
}

/// The disks of every ClickHouse replica are looked at, not those of the one asked. One that is
/// full is told while another replica is away, but that all have room only once each answered.
#[tokio::test]
async fn a_full_disk_of_any_clickhouse_replica_is_told() -> TestResult {
    for (free, is_failing) in [
        ([Some(60), Some(50), Some(4)], Some(true)),
        ([Some(60), None, Some(4)], Some(true)),
        ([Some(60), None, Some(50)], None),
        ([Some(60), Some(50), Some(50)], Some(false)),
    ] {
        let clickhouse = crate::test_helpers::clickhouse_cluster(free).await?;
        let settings = near_limit_from(80.0);
        let signal = read_clickhouse_disk(Some(&clickhouse), "oneuptime", settings).await;
        assert_eq!(
            signal.map(|signal| signal.is_failing),
            is_failing,
            "{free:?}"
        );
    }
    Ok(())
}

/// ClickHouse pushing back is told from the mark the telemetry writer keeps in the server's cache,
/// a Valkey or, where there is none, its own (#17579).
#[tokio::test]
async fn clickhouse_pushing_back_is_read_from_the_servers_own_cache(
) -> Result<(), Box<dyn std::error::Error>> {
    let cache = LocalCacheBackend::new(10);
    assert_eq!(read_clickhouse_backpressure(&cache).await, Some(false));
    let window = std::time::Duration::from_secs(120);
    cache
        .set(INSERT_BACKPRESSURE_KEY, "1".to_string(), window)
        .await?;
    assert_eq!(read_clickhouse_backpressure(&cache).await, Some(true));
    Ok(())
}
