use super::*;
use chrono::TimeZone;

fn at(hours: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0)
        .single()
        .unwrap_or_default()
        + chrono::Duration::hours(hours)
}

#[test]
fn an_expired_secret_reads_as_entra_says_it() {
    let body = json!({
        "error": "invalid_client",
        "error_description": "AADSTS7000222: The provided client secret keys for app 'abc' are expired. Visit the Azure portal to create new keys for your app: https://aka.ms/NewClientSecret. Trace ID: 1 Correlation ID: 2 Timestamp: 2026-12-16 12:00:00Z",
        "error_codes": [7000222],
        "trace_id": "1",
        "correlation_id": "2",
    });
    let reading = read_entra_error_answer(401, &body);
    assert!(reading.is_refusal);
    assert_eq!(reading.problem, Some(WorkspaceAppProblem::SecretExpired));
    assert_eq!(reading.code.as_deref(), Some("AADSTS7000222"));
    assert_eq!(
        reading.description.as_deref(),
        Some("AADSTS7000222: The provided client secret keys for app 'abc' are expired.")
    );
}

#[test]
fn entra_unavailable_is_no_refusal() {
    let body = json!({ "error": "temporarily_unavailable", "error_description": "AADSTS50000: try later." });
    let reading = read_entra_error_answer(503, &body);
    assert!(!reading.is_refusal);
    assert_eq!(reading.code.as_deref(), Some("AADSTS50000"));
    assert!(reading.detail.is_some());
}

#[test]
fn a_refusal_without_a_code_is_a_sign_in_refused() {
    let reading = read_entra_error_answer(400, &json!({ "error": "invalid_scope" }));
    assert!(reading.is_refusal);
    assert_eq!(reading.problem, Some(WorkspaceAppProblem::SignInRefused));
    assert_eq!(reading.code, None);
}

#[test]
fn a_check_is_due_daily_and_hourly_while_failing() {
    let mut entry = MicrosoftTeamsAppHealthEntry::default();
    assert!(is_microsoft_teams_check_due(&entry, at(0)));
    entry.last_checked_at = Some(iso(at(0)));
    assert!(!is_microsoft_teams_check_due(&entry, at(23)));
    assert!(is_microsoft_teams_check_due(&entry, at(24)));
    entry.failing_since = Some(iso(at(0)));
    entry.last_failed_at = Some(iso(at(0)));
    assert!(!is_microsoft_teams_check_due(&entry, at(0)));
    assert!(is_microsoft_teams_check_due(&entry, at(1)));
}

#[test]
fn a_fingerprint_is_a_keyed_hash_of_length_prefixed_parts() {
    let one = fingerprint("key", &[Some("microsoft-teams"), Some(" a "), None]);
    let two = fingerprint("key", &[Some("microsoft-teams"), Some("a"), Some("")]);
    assert_eq!(one, two);
    assert_ne!(
        one,
        fingerprint("other", &[Some("microsoft-teams"), Some("a")])
    );
    assert_eq!(one.len(), 64);
}

#[test]
fn an_entry_learned_with_other_settings_reads_as_nothing_known() {
    let stored = json!({
        "fingerprint": "old",
        "lastSignedInAt": "2026-12-16T12:00:00Z",
        "incomingFingerprint": "in",
        "incomingRefusedSince": "2026-12-16T12:00:00.000Z",
        "lastIncomingRefusedAt": "2026-12-16T12:00:00.000Z",
        "incomingRefusedCount": 3,
        "incomingProblem": "bot-app-id-mismatch",
    });
    let entry = read_microsoft_teams_entry(Some(&stored));
    assert_eq!(
        entry.last_signed_in_at.as_deref(),
        Some("2026-12-16T12:00:00.000Z")
    );
    let current = current_microsoft_teams_entry(&entry, "new", Some("in"));
    assert_eq!(current.fingerprint.as_deref(), Some("new"));
    assert_eq!(current.last_signed_in_at, None);
    assert_eq!(current.incoming_refused_count, 3);
    let moved = current_microsoft_teams_entry(&entry, "new", Some("moved"));
    assert_eq!(moved.incoming_refused_count, 0);
}

fn teams_settings(
    client_id: &str,
    client_secret: &str,
    tenant_id: &str,
) -> MicrosoftTeamsAppSettings {
    let set = |value: &str| (!value.is_empty()).then(|| value.to_string());
    MicrosoftTeamsAppSettings {
        client_id: set(client_id),
        client_secret: set(client_secret),
        tenant_id: set(tenant_id),
        ..MicrosoftTeamsAppSettings::default()
    }
}

fn teams_status(
    settings: &MicrosoftTeamsAppSettings,
    entry: &MicrosoftTeamsAppHealthEntry,
) -> WorkspaceAppStatus {
    microsoft_teams_status(&settings.settings(), entry, settings.client_id.as_deref())
}

#[test]
fn the_teams_app_is_not_set_up_or_set_up_in_part_by_its_settings() {
    let entry = MicrosoftTeamsAppHealthEntry {
        last_signed_in_at: Some(iso(at(0))),
        ..MicrosoftTeamsAppHealthEntry::default()
    };
    let none = teams_status(&teams_settings("", " ", ""), &entry);
    assert_eq!(none.state, WorkspaceAppState::NotSetUp);
    assert_eq!(none.app, WorkspaceApp::MicrosoftTeams);
    assert!(none.failures.is_empty());
    assert_eq!(none.last_worked_at, None);

    // A value of spaces is no setting.
    let part = teams_status(&teams_settings("app", " ", ""), &entry);
    assert_eq!(part.state, WorkspaceAppState::Failing);
    assert_eq!(part.failures.len(), 1);
    assert_eq!(
        part.failures[0].problem,
        WorkspaceAppProblem::SettingMissing
    );
    assert_eq!(
        part.failures[0].setting.as_deref(),
        Some("MICROSOFT_TEAMS_APP_CLIENT_SECRET, MICROSOFT_TEAMS_APP_TENANT_ID")
    );
    assert_eq!(
        part.last_worked_at.as_deref(),
        Some("2026-12-16T12:00:00.000Z")
    );
    assert_eq!(part.outage_failure(), None);
}

#[test]
fn the_teams_app_works_once_entra_signed_it_in_unless_a_later_check_could_not_ask() {
    let settings = teams_settings("app", "secret", "tenant");
    let mut entry = MicrosoftTeamsAppHealthEntry::default();
    assert_eq!(
        teams_status(&settings, &entry).state,
        WorkspaceAppState::Untested
    );

    entry.last_signed_in_at = Some(iso(at(0)));
    let working = teams_status(&settings, &entry);
    assert_eq!(working.state, WorkspaceAppState::Working);
    assert_eq!(
        working.last_worked_at.as_deref(),
        Some("2026-12-16T12:00:00.000Z")
    );

    // A check that could not ask, before the sign-in: still working.
    entry.last_checked_at = Some(iso(at(-1)));
    entry.check_problem = Some("connect ETIMEDOUT".to_string());
    let older = teams_status(&settings, &entry);
    assert_eq!(older.state, WorkspaceAppState::Working);
    assert_eq!(older.check_problem, None);
    assert_eq!(
        older.last_checked_at.as_deref(),
        Some("2026-12-16T11:00:00.000Z")
    );

    // Since the sign-in: not checked, and why.
    entry.last_checked_at = Some(iso(at(1)));
    let newer = teams_status(&settings, &entry);
    assert_eq!(newer.state, WorkspaceAppState::Untested);
    assert_eq!(newer.check_problem.as_deref(), Some("connect ETIMEDOUT"));
}

#[test]
fn the_teams_app_fails_while_entra_its_bot_or_teams_tokens_refuse_it() {
    let settings = teams_settings("app-id", "secret", "tenant");
    let mut entry = MicrosoftTeamsAppHealthEntry {
        last_signed_in_at: Some(iso(at(-48))),
        failing_since: Some(iso(at(-2))),
        last_failed_at: Some(iso(at(0))),
        problem: Some(WorkspaceAppProblem::SecretExpired),
        error_code: Some("AADSTS7000222".to_string()),
        error_description: Some(
            "AADSTS7000222: The provided client secret keys are expired.".to_string(),
        ),
        ..MicrosoftTeamsAppHealthEntry::default()
    };
    let failing = teams_status(&settings, &entry);
    assert_eq!(failing.state, WorkspaceAppState::Failing);
    assert_eq!(
        failing.failures,
        vec![WorkspaceAppFailure {
            problem: WorkspaceAppProblem::SecretExpired,
            since: Some("2026-12-16T10:00:00.000Z".to_string()),
            code: Some("AADSTS7000222".to_string()),
            error: Some("AADSTS7000222: The provided client secret keys are expired.".to_string()),
            setting: None,
            app_id: None,
        }]
    );
    assert_eq!(
        failing.outage_failure().map(|failure| failure.problem),
        Some(WorkspaceAppProblem::SecretExpired)
    );

    // A refusal with no problem kept, nor words: sign-in refused, in its code.
    entry.problem = None;
    entry.error_description = None;
    let refused = teams_status(&settings, &entry);
    assert_eq!(
        refused.failures[0].problem,
        WorkspaceAppProblem::SignInRefused
    );
    assert_eq!(refused.failures[0].error.as_deref(), Some("AADSTS7000222"));

    // The Bot Framework refusing the bot, and Teams' tokens for another app
    // ID, three at least: each a failure, with the app ID the server runs with.
    entry.failing_since = None;
    entry.bot_refused_since = Some(iso(at(-1)));
    entry.bot_refusal = Some("403 BotNotRegistered".to_string());
    entry.incoming_refused_since = Some(iso(at(-3)));
    entry.last_incoming_refused_at = Some(iso(at(0)));
    entry.incoming_problem = Some(WorkspaceAppProblem::BotAppIdMismatch);
    entry.incoming_refusal = Some("other-app".to_string());
    entry.incoming_refused_count = 2;
    let two = teams_status(&settings, &entry);
    assert_eq!(
        two.failures
            .iter()
            .map(|failure| failure.problem)
            .collect::<Vec<_>>(),
        vec![WorkspaceAppProblem::BotRefused]
    );
    assert_eq!(
        two.failures[0].code.as_deref(),
        Some("403 BotNotRegistered")
    );
    entry.incoming_refused_count = 3;
    let three = teams_status(&settings, &entry);
    assert_eq!(three.failures.len(), 2);
    assert_eq!(
        three.failures[1].problem,
        WorkspaceAppProblem::BotAppIdMismatch
    );
    assert_eq!(three.failures[1].app_id.as_deref(), Some("app-id"));
    assert_eq!(three.failures[1].code.as_deref(), Some("other-app"));
    entry.incoming_problem = Some(WorkspaceAppProblem::BotCloudMismatch);
    assert_eq!(teams_status(&settings, &entry).failures[1].app_id, None);
}

#[test]
fn the_status_reads_the_whole_entry_of_the_settings_now() {
    let settings = MicrosoftTeamsAppSettings {
        encryption_secret: Some("key".to_string()),
        ..teams_settings("app", "secret", "tenant")
    };
    let stored = json!({
        "fingerprint": settings.fingerprint(),
        "lastSignedInAt": "2026-12-14T12:00:00.000Z",
        "failingSince": "2026-12-16T10:00:00.000Z",
        "lastFailedAt": "2026-12-16T12:00:00.000Z",
        "problem": "secret-expired",
        "errorCode": "AADSTS7000222",
        "botRefusedSince": "2026-12-16T11:00:00.000Z",
        "botRefusal": "401 Unauthorized",
    });
    let status = settings.status(Some(&stored));
    assert_eq!(status.state, WorkspaceAppState::Failing);
    assert_eq!(
        status
            .failures
            .iter()
            .map(|failure| failure.problem)
            .collect::<Vec<_>>(),
        vec![
            WorkspaceAppProblem::SecretExpired,
            WorkspaceAppProblem::BotRefused
        ]
    );
    // Learned with another secret: nothing known.
    let moved = MicrosoftTeamsAppSettings {
        client_secret: Some("new".to_string()),
        ..settings.clone()
    };
    assert_eq!(
        moved.status(Some(&stored)).state,
        WorkspaceAppState::Untested
    );
    assert_eq!(
        teams_settings("", "", "").status(Some(&stored)).state,
        WorkspaceAppState::NotSetUp
    );
}

const MINUTE: i64 = 60 * 1000;
const HOUR: i64 = 60 * MINUTE;

fn at_ms(offset: i64) -> DateTime<Utc> {
    at(0) + chrono::Duration::milliseconds(offset)
}

/// The Slack entry after each request, accepted or not, as the rules make it.
fn slack_after(events: &[(i64, bool)], from: SlackAppHealthEntry) -> SlackAppHealthEntry {
    events.iter().fold(from, |entry, (offset, is_accepted)| {
        with_slack_request(&entry, *is_accepted, at_ms(*offset))
    })
}

/// A refusal each minute, from the first minute to the last.
fn refused_every_minute(first: i64, last: i64) -> Vec<(i64, bool)> {
    (first..=last)
        .map(|minute| (minute * MINUTE, false))
        .collect()
}

fn slack_settings() -> SlackAppSettings {
    SlackAppSettings {
        client_id: Some("client".to_string()),
        client_secret: Some("secret".to_string()),
        signing_secret: Some("signing".to_string()),
        encryption_secret: Some("key".to_string()),
    }
}

fn slack_of(entry: &SlackAppHealthEntry) -> WorkspaceAppStatus {
    slack_status(&slack_settings().settings(), entry)
}

#[test]
fn slacks_requests_refused_for_ten_minutes_three_times_say_the_signing_secret_is_wrong() {
    let entry = slack_after(&refused_every_minute(0, 10), SlackAppHealthEntry::default());
    assert!(entry.is_signing_secret_refused());
    assert_eq!(entry.refused_since, Some(iso(at(0))));
    let status = slack_of(&entry);
    assert_eq!(status.state, WorkspaceAppState::Failing);
    assert_eq!(
        status.failures,
        vec![WorkspaceAppFailure::of(
            WorkspaceAppProblem::SigningSecretRefused,
            Some(iso(at(0))),
            None
        )]
    );

    // Nine minutes is not yet; two stray refusals are no pattern.
    assert!(
        !slack_after(&refused_every_minute(0, 9), SlackAppHealthEntry::default())
            .is_signing_secret_refused()
    );
    let stray = slack_after(
        &[(0, false), (30 * MINUTE, false)],
        SlackAppHealthEntry::default(),
    );
    assert!(!stray.is_signing_secret_refused());
    assert_eq!(slack_of(&stray).state, WorkspaceAppState::Untested);

    // A request accepted in between starts the count again.
    let mut events = refused_every_minute(0, 6);
    events.push((7 * MINUTE, true));
    events.extend(refused_every_minute(8, 15));
    let again = slack_after(&events, SlackAppHealthEntry::default());
    assert_eq!(again.refused_since, Some(iso(at_ms(8 * MINUTE))));
    assert!(!again.is_signing_secret_refused());

    // Refusals more than an hour apart, before they say anything, are no run.
    let apart = slack_after(
        &[(0, false), (5 * MINUTE, false), (2 * HOUR, false)],
        SlackAppHealthEntry::default(),
    );
    assert_eq!(apart.refused_since, Some(iso(at_ms(2 * HOUR))));
    assert_eq!(apart.refused_count, 1);

    // Once failing it stays so, however far apart, until one is accepted.
    let mut events = refused_every_minute(0, 10);
    events.push((5 * HOUR, false));
    let failing = slack_after(&events, SlackAppHealthEntry::default());
    assert_eq!(failing.refused_since, Some(iso(at(0))));
    assert!(failing.is_signing_secret_refused());
    let fixed = slack_after(&[(6 * HOUR, true)], failing);
    assert!(!fixed.is_signing_secret_refused());
    let status = slack_of(&fixed);
    assert_eq!(status.state, WorkspaceAppState::Working);
    assert_eq!(status.last_worked_at, Some(iso(at_ms(6 * HOUR))));
}

#[test]
fn a_slack_request_is_news_at_first_every_few_minutes_when_it_fails_then_hourly() {
    let first = SlackAppHealthEntry::default();
    assert!(is_slack_request_news(&first, false, at(0)));
    let one = with_slack_request(&first, false, at(0));
    assert!(!is_slack_request_news(&one, false, at_ms(4 * MINUTE)));
    assert!(is_slack_request_news(&one, false, at_ms(5 * MINUTE)));
    let two = with_slack_request(&one, false, at_ms(5 * MINUTE));
    // The third, ten minutes after the first, makes it fail: news at once.
    assert!(is_slack_request_news(
        &two,
        false,
        at_ms(SLACK_REFUSALS_FAILING_AFTER_MS)
    ));
    let failing = with_slack_request(&two, false, at_ms(SLACK_REFUSALS_FAILING_AFTER_MS));
    assert!(!is_slack_request_news(
        &failing,
        false,
        at_ms(SLACK_REFUSALS_FAILING_AFTER_MS + 30 * MINUTE)
    ));
    assert!(is_slack_request_news(
        &failing,
        false,
        at_ms(SLACK_REFUSALS_FAILING_AFTER_MS + HOUR)
    ));
    // Accepted after refusals: at once; then hourly.
    assert!(is_slack_request_news(&failing, true, at_ms(HOUR)));
    let working = with_slack_request(&failing, true, at_ms(HOUR));
    assert!(!is_slack_request_news(
        &working,
        true,
        at_ms(HOUR + 59 * MINUTE)
    ));
    assert!(is_slack_request_news(&working, true, at_ms(2 * HOUR)));
}

#[test]
fn a_slack_entry_reads_counted_runs_only_and_forgets_each_half_with_its_settings() {
    let stored = json!({
        "signingSecretFingerprint": "old-signing",
        "lastAcceptedAt": "2026-12-16T12:00:00Z",
        "refusedSince": "2026-12-16T12:00:00.000Z",
        "lastRefusedAt": "2026-12-16T12:20:00.000Z",
        "refusedCount": 9,
        "clientFingerprint": "client",
        "exchangeFailingSince": "2026-12-16T11:00:00.000Z",
        "lastExchangeFailedAt": "2026-12-16T11:30:00.000Z",
        "exchangeError": "bad_client_secret",
    });
    // A run noted before only connected workspaces counted is not read.
    let uncounted = read_slack_entry(Some(&stored));
    assert_eq!(uncounted.refused_since, None);
    assert_eq!(uncounted.refused_count, 0);
    assert!(!uncounted.refusals_of_connected_workspaces);
    assert_eq!(
        uncounted.last_accepted_at,
        Some("2026-12-16T12:00:00.000Z".to_string())
    );
    let mut counted_json = stored.clone();
    counted_json["refusalsOfConnectedWorkspaces"] = json!(true);
    let counted = read_slack_entry(Some(&counted_json));
    assert_eq!(counted.refused_count, 9);
    assert!(counted.is_signing_secret_refused());

    // A new signing secret: the requests' half is nothing known; the exchanges' kept.
    let current = current_slack_entry(&counted, "new-signing", "client");
    assert_eq!(
        current.signing_secret_fingerprint,
        Some("new-signing".to_string())
    );
    assert_eq!(current.last_accepted_at, None);
    assert_eq!(current.refused_count, 0);
    assert_eq!(
        current.exchange_error,
        Some("bad_client_secret".to_string())
    );
    let moved = current_slack_entry(&counted, "old-signing", "new-client");
    assert_eq!(moved.refused_count, 9);
    assert_eq!(moved.exchange_failing_since, None);
    assert_eq!(moved.exchange_error, None);

    // Written in Node's shape: every key, a null for what is not known.
    let written = SlackAppHealthEntry::default().to_json();
    assert_eq!(written["refusedCount"], json!(0));
    assert_eq!(written["refusalsOfConnectedWorkspaces"], json!(false));
    assert_eq!(written["exchangeError"], Value::Null);
    assert_eq!(written.as_object().map(Map::len), Some(11));
}

#[test]
fn a_refused_request_counts_only_when_it_names_a_connected_workspace() {
    let ids = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
    assert_eq!(
        read_slack_workspace_ids(&ids(&[
            " T0123ABCD ",
            "E0123",
            "T0123ABCD",
            "t0123",
            "T",
            "X-1"
        ])),
        ids(&["T0123ABCD", "E0123"])
    );
    assert_eq!(
        read_slack_workspace_ids(&ids(&["T1", "T2", "T3", "T4", "T5"])).len(),
        MAX_SLACK_WORKSPACE_IDS
    );
    let connected: std::collections::HashSet<String> = ["E0123".to_string()].into_iter().collect();
    assert!(is_refusal_counted(&ids(&["T0999", "E0123"]), &connected));
    assert!(!is_refusal_counted(&ids(&["T0999"]), &connected));
    assert!(!is_refusal_counted(&[], &connected));
    assert!(!is_refusal_counted(
        &ids(&["E0123"]),
        &std::collections::HashSet::new()
    ));
}

#[test]
fn slacks_token_exchanges_refused_for_the_apps_credentials_fail_it_until_one_works() {
    assert!(is_slack_client_error("invalid_client_id"));
    assert!(is_slack_client_error(" bad_client_secret "));
    assert!(!is_slack_client_error("invalid_code"));
    let refused = SlackExchangeOutcome::Refused("bad_client_secret".to_string());
    let entry = SlackAppHealthEntry::default();
    assert!(is_slack_exchange_news(&entry, &refused, at(0)));
    let failing = with_slack_exchange(&entry, &refused, at(0));
    let status = slack_of(&failing);
    assert_eq!(status.state, WorkspaceAppState::Failing);
    assert_eq!(
        status.failures[0].problem,
        WorkspaceAppProblem::ClientCredentialsRefused
    );
    assert_eq!(
        status.failures[0].code,
        Some("bad_client_secret".to_string())
    );
    assert_eq!(status.failures[0].since, Some(iso(at(0))));
    // The same an hour later; another error at once.
    let later = with_slack_exchange(&failing, &refused, at(1));
    assert_eq!(later.exchange_failing_since, Some(iso(at(0))));
    assert!(!is_slack_exchange_news(
        &failing,
        &refused,
        at_ms(59 * MINUTE)
    ));
    assert!(is_slack_exchange_news(&failing, &refused, at(1)));
    assert!(is_slack_exchange_news(
        &failing,
        &SlackExchangeOutcome::Refused("invalid_client_id".to_string()),
        at_ms(MINUTE)
    ));
    // One that works clears it, at once; then hourly.
    assert!(is_slack_exchange_news(
        &failing,
        &SlackExchangeOutcome::Exchanged,
        at_ms(MINUTE)
    ));
    let working = with_slack_exchange(&failing, &SlackExchangeOutcome::Exchanged, at(2));
    assert_eq!(slack_of(&working).state, WorkspaceAppState::Working);
    assert_eq!(slack_of(&working).last_worked_at, Some(iso(at(2))));
    assert!(!is_slack_exchange_news(
        &working,
        &SlackExchangeOutcome::Exchanged,
        at_ms(2 * HOUR + MINUTE)
    ));
    assert!(is_slack_exchange_news(
        &working,
        &SlackExchangeOutcome::Exchanged,
        at(3)
    ));
}

#[test]
fn the_apps_settings_never_print_a_secret() {
    let slack = format!("{:?}", slack_settings());
    assert!(
        !slack.contains("secret\"") && !slack.contains("signing\""),
        "{slack}"
    );
    assert!(slack.contains("has_signing_secret: true"), "{slack}");
    let teams = format!(
        "{:?}",
        MicrosoftTeamsAppSettings {
            encryption_secret: Some("key".to_string()),
            ..teams_settings("app", "teams-secret", "tenant")
        }
    );
    assert!(
        !teams.contains("teams-secret") && !teams.contains("\"key\""),
        "{teams}"
    );
}

#[test]
fn the_slack_app_is_not_set_up_or_set_up_in_part_by_its_settings() {
    let none = SlackAppSettings::default().status(None);
    assert_eq!(none.state, WorkspaceAppState::NotSetUp);
    let part = SlackAppSettings {
        signing_secret: Some(" ".to_string()),
        client_id: Some("client".to_string()),
        ..SlackAppSettings::default()
    }
    .status(None);
    assert_eq!(part.state, WorkspaceAppState::Failing);
    assert_eq!(
        part.failures[0].setting.as_deref(),
        Some("SLACK_APP_CLIENT_SECRET, SLACK_APP_SIGNING_SECRET")
    );
    // An entry learned with other settings reads as nothing known.
    let settings = slack_settings();
    let stored = json!({
        "signingSecretFingerprint": settings.signing_secret_fingerprint(),
        "lastAcceptedAt": "2026-12-16T12:00:00.000Z",
        "clientFingerprint": "another",
        "lastExchangedAt": "2026-12-16T13:00:00.000Z",
    });
    let status = settings.status(Some(&stored));
    assert_eq!(status.state, WorkspaceAppState::Working);
    assert_eq!(
        status.last_worked_at.as_deref(),
        Some("2026-12-16T12:00:00.000Z")
    );
    assert_ne!(
        settings.signing_secret_fingerprint(),
        settings.client_fingerprint()
    );
}

fn refusal(code: &str) -> MicrosoftTeamsSignInOutcome {
    MicrosoftTeamsSignInOutcome::NotSignedIn(EntraErrorReading {
        is_refusal: true,
        problem: WorkspaceAppProblem::of_entra_code(code),
        code: Some(code.to_string()),
        description: None,
        detail: None,
    })
}

#[test]
fn a_teams_sign_in_is_news_when_it_changes_and_an_hour_later() {
    let entry = MicrosoftTeamsAppHealthEntry::default();
    let expired = refusal("AADSTS7000222");
    assert!(is_microsoft_teams_sign_in_news(&entry, &expired, at(0)));
    let failing = with_microsoft_teams_sign_in(&entry, &expired, at(0));
    assert!(!is_microsoft_teams_sign_in_news(
        &failing,
        &expired,
        at_ms(59 * MINUTE)
    ));
    assert!(is_microsoft_teams_sign_in_news(&failing, &expired, at(1)));
    assert!(is_microsoft_teams_sign_in_news(
        &failing,
        &refusal("AADSTS7000215"),
        at_ms(MINUTE)
    ));
    // No answer from Entra is never news.
    let unanswered =
        MicrosoftTeamsSignInOutcome::NotSignedIn(entra_not_answered("connect ETIMEDOUT"));
    assert!(!is_microsoft_teams_sign_in_news(&entry, &unanswered, at(0)));
    assert_eq!(
        with_microsoft_teams_sign_in(&failing, &unanswered, at(1)),
        failing
    );
    // A sign-in after refusals at once; else hourly.
    let signed_in = MicrosoftTeamsSignInOutcome::SignedIn;
    assert!(is_microsoft_teams_sign_in_news(
        &failing,
        &signed_in,
        at_ms(MINUTE)
    ));
    let working = with_microsoft_teams_sign_in(&failing, &signed_in, at(2));
    assert!(!is_microsoft_teams_sign_in_news(
        &working,
        &signed_in,
        at_ms(2 * HOUR + MINUTE)
    ));
    assert!(is_microsoft_teams_sign_in_news(&working, &signed_in, at(3)));
}

#[test]
fn the_bot_framework_refusing_the_bot_fails_teams_until_a_post_goes_out() {
    let settings = teams_settings("app-id", "secret", "tenant");
    let signed_in = MicrosoftTeamsAppHealthEntry {
        last_signed_in_at: Some(iso(at(-1))),
        ..MicrosoftTeamsAppHealthEntry::default()
    };
    let refused = MicrosoftTeamsPostOutcome::Refused("403 BotNotRegistered".to_string());
    assert!(is_microsoft_teams_post_news(&signed_in, &refused, at(0)));
    // A post that goes out while nothing is wrong is never news.
    assert!(!is_microsoft_teams_post_news(
        &signed_in,
        &MicrosoftTeamsPostOutcome::Posted,
        at(0)
    ));
    let failing = with_microsoft_teams_post(&signed_in, &refused, at(0));
    let status = teams_status(&settings, &failing);
    assert_eq!(status.state, WorkspaceAppState::Failing);
    assert_eq!(status.failures[0].problem, WorkspaceAppProblem::BotRefused);
    assert_eq!(
        status.failures[0].code.as_deref(),
        Some("403 BotNotRegistered")
    );
    assert_eq!(status.failures[0].since, Some(iso(at(0))));
    let again = with_microsoft_teams_post(&failing, &refused, at(1));
    assert_eq!(again.bot_refused_since, Some(iso(at(0))));
    assert!(!is_microsoft_teams_post_news(
        &failing,
        &refused,
        at_ms(59 * MINUTE)
    ));
    assert!(is_microsoft_teams_post_news(&failing, &refused, at(1)));
    assert!(is_microsoft_teams_post_news(
        &failing,
        &MicrosoftTeamsPostOutcome::Refused("401 Unauthorized".to_string()),
        at_ms(MINUTE)
    ));
    assert!(is_microsoft_teams_post_news(
        &failing,
        &MicrosoftTeamsPostOutcome::Posted,
        at_ms(MINUTE)
    ));
    let posted = with_microsoft_teams_post(&failing, &MicrosoftTeamsPostOutcome::Posted, at(2));
    assert_eq!(posted.bot_refused_since, None);
    assert_eq!(
        teams_status(&settings, &posted).state,
        WorkspaceAppState::Working
    );
}

#[test]
fn three_tokens_teams_sends_for_another_app_fail_teams_until_one_is_accepted() {
    let settings = teams_settings("app-id", "secret", "tenant");
    let mismatch = MicrosoftTeamsIncomingOutcome::Refused {
        problem: WorkspaceAppProblem::BotAppIdMismatch,
        refusal: "other-app".to_string(),
    };
    let signed_in = MicrosoftTeamsAppHealthEntry {
        last_signed_in_at: Some(iso(at(-1))),
        ..MicrosoftTeamsAppHealthEntry::default()
    };
    // Each refusal is news until they fail, however close together.
    let mut entry = signed_in.clone();
    for minute in 0..3 {
        assert!(is_microsoft_teams_incoming_news(
            &entry,
            &mismatch,
            at_ms(minute)
        ));
        entry = with_microsoft_teams_incoming(&entry, &mismatch, at_ms(minute));
    }
    assert_eq!(entry.incoming_refused_count, 3);
    assert_eq!(entry.incoming_refused_since, Some(iso(at(0))));
    let status = teams_status(&settings, &entry);
    assert_eq!(
        status.failures[0].problem,
        WorkspaceAppProblem::BotAppIdMismatch
    );
    assert_eq!(status.failures[0].app_id.as_deref(), Some("app-id"));
    // Then the same hourly, another reason or app ID every few minutes.
    assert!(!is_microsoft_teams_incoming_news(
        &entry,
        &mismatch,
        at_ms(30 * MINUTE)
    ));
    assert!(is_microsoft_teams_incoming_news(
        &entry,
        &mismatch,
        at_ms(2 + HOUR)
    ));
    let other = MicrosoftTeamsIncomingOutcome::Refused {
        problem: WorkspaceAppProblem::BotCloudMismatch,
        refusal: "https://api.botframework.us".to_string(),
    };
    assert!(!is_microsoft_teams_incoming_news(
        &entry,
        &other,
        at_ms(4 * MINUTE)
    ));
    assert!(is_microsoft_teams_incoming_news(
        &entry,
        &other,
        at_ms(5 * MINUTE + 2)
    ));
    // One accepted clears them: news only while refusals are noted.
    assert!(!is_microsoft_teams_incoming_news(
        &signed_in,
        &MicrosoftTeamsIncomingOutcome::Accepted,
        at(0)
    ));
    assert!(is_microsoft_teams_incoming_news(
        &entry,
        &MicrosoftTeamsIncomingOutcome::Accepted,
        at(0)
    ));
    let accepted =
        with_microsoft_teams_incoming(&entry, &MicrosoftTeamsIncomingOutcome::Accepted, at(1));
    assert_eq!(accepted.incoming_refused_count, 0);
    assert_eq!(accepted.incoming_problem, None);
    assert_eq!(
        teams_status(&settings, &accepted).state,
        WorkspaceAppState::Working
    );
}

#[test]
fn both_apps_summarize_as_the_server_setup_check_reads_them() {
    let status = |app, state, since: Option<String>, worked: Option<String>| WorkspaceAppStatus {
        app,
        state,
        failures: since
            .map(|since| {
                vec![WorkspaceAppFailure::of(
                    WorkspaceAppProblem::SecretExpired,
                    Some(since),
                    Some("AADSTS7000222".to_string()),
                )]
            })
            .unwrap_or_default(),
        last_worked_at: worked,
        last_checked_at: None,
        check_problem: None,
    };
    let none = status(WorkspaceApp::Slack, WorkspaceAppState::NotSetUp, None, None);
    assert_eq!(
        summarize(&[none.clone(), none.clone()]),
        WorkspaceAppsSummary {
            state: WorkspaceAppState::NotSetUp,
            time: None
        }
    );
    let working = status(
        WorkspaceApp::Slack,
        WorkspaceAppState::Working,
        None,
        Some(iso(at(1))),
    );
    let later = status(
        WorkspaceApp::MicrosoftTeams,
        WorkspaceAppState::Working,
        None,
        Some(iso(at(2))),
    );
    assert_eq!(
        summarize(&[working.clone(), later.clone()]),
        WorkspaceAppsSummary {
            state: WorkspaceAppState::Working,
            time: Some(iso(at(2)))
        }
    );
    let untested = status(
        WorkspaceApp::MicrosoftTeams,
        WorkspaceAppState::Untested,
        None,
        None,
    );
    assert_eq!(
        summarize(&[working.clone(), untested]).state,
        WorkspaceAppState::Untested
    );
    let failing = status(
        WorkspaceApp::MicrosoftTeams,
        WorkspaceAppState::Failing,
        Some(iso(at(-3))),
        Some(iso(at(-10))),
    );
    assert_eq!(
        summarize(&[working, failing.clone(), none]),
        WorkspaceAppsSummary {
            state: WorkspaceAppState::Failing,
            time: Some(iso(at(-3)))
        }
    );

    // As the checklist's answer carries it, for `parseStatuses`.
    let written = failing.to_json();
    assert_eq!(written["app"], json!("microsoft-teams"));
    assert_eq!(written["state"], json!("failing"));
    assert_eq!(written["failures"][0]["problem"], json!("secret-expired"));
    assert_eq!(written["failures"][0]["setting"], Value::Null);
    assert!(written["failures"][0].get("appId").is_none());
    assert_eq!(written["lastCheckedAt"], Value::Null);
    let with_app_id = WorkspaceAppStatus {
        failures: vec![WorkspaceAppFailure {
            app_id: Some("app-id".to_string()),
            ..WorkspaceAppFailure::of(WorkspaceAppProblem::BotAppIdMismatch, None, None)
        }],
        ..failing
    };
    assert_eq!(
        with_app_id.to_json()["failures"][0]["appId"],
        json!("app-id")
    );
}

#[test]
fn a_token_answer_that_is_no_json_is_read_as_msal_reads_it() {
    let reading = read_entra_token_answer(502, Some("Bad Gateway"), "<html>proxy</html>");
    assert!(!reading.is_refusal);
    let refused = read_entra_token_answer(
        401,
        Some("Unauthorized"),
        r#"{"error":"invalid_client","error_description":"AADSTS7000215: Invalid client secret provided.","error_codes":[7000215]}"#,
    );
    assert!(refused.is_refusal);
    assert_eq!(refused.problem, Some(WorkspaceAppProblem::SecretInvalid));
    assert!(!entra_not_answered("connect ECONNREFUSED").is_refusal);

    assert_eq!(
        WorkspaceAppProblem::of_entra_code("AADSTS7000222"),
        Some(WorkspaceAppProblem::SecretExpired)
    );
    assert_eq!(
        WorkspaceAppProblem::of_entra_code("AADSTS7000215"),
        Some(WorkspaceAppProblem::SecretInvalid)
    );
    assert_eq!(
        WorkspaceAppProblem::of_entra_code("AADSTS700016"),
        Some(WorkspaceAppProblem::AppNotFound)
    );
    assert_eq!(
        WorkspaceAppProblem::of_entra_code("AADSTS90002"),
        Some(WorkspaceAppProblem::TenantNotFound)
    );
    assert_eq!(
        WorkspaceAppProblem::of_entra_code("AADSTS900023"),
        Some(WorkspaceAppProblem::TenantNotFound)
    );
    assert_eq!(
        WorkspaceAppProblem::of_entra_code("AADSTS7000112"),
        Some(WorkspaceAppProblem::AppDisabled)
    );
    assert_eq!(WorkspaceAppProblem::of_entra_code("AADSTS999999"), None);
    assert_eq!(WorkspaceApp::Slack.title(), "Slack");
    assert_eq!(WorkspaceApp::MicrosoftTeams.title(), "Microsoft Teams");
    assert_eq!(WorkspaceApp::Slack.as_str(), "slack");
    assert_eq!(WorkspaceApp::MicrosoftTeams.as_str(), "microsoft-teams");
    assert_eq!(WorkspaceAppState::NotSetUp.as_str(), "not-set-up");
    assert_eq!(WorkspaceAppState::Untested.as_str(), "untested");
    assert_eq!(WorkspaceAppState::Working.as_str(), "working");
    assert_eq!(WorkspaceAppState::Failing.as_str(), "failing");
}
