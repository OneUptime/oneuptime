//! Whoever is called about their page answers it with a key. Twilio posts the key to the address
//! that the call was given, and signs that for the account which placed the call. Each call here
//! is placed by a page, and a local server stands in for Twilio.

use crate::blocked_project_pages_pg::written;
use crate::on_call_world::{
    run_sql, Kind, OnCallWorld, Severity, State, TestResult, BOB, CAT, PROJECT, SECRET,
};
use crate::page_calls_pg::{press, Asked, Heard, Twilio, QUESTION};
use axum::http::StatusCode;
use chrono::Utc;
use ou_config::EnvSource;
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_domain_incidents::pg::PgTwilioAccounts;
use ou_domain_incidents::state::IncidentsDomainState;
use ou_domain_incidents::twilio::{TwilioAccountSource as _, TwilioCallbackKey};
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

/// The server's account, which `Twilio::calling` saves in the Admin Dashboard, and its token.
const SAVED: (&str, &str) = ("AC1", "token");

/// A server started with `variables`, which pages through the same accounts as it checks.
fn server_with(w: &mut OnCallWorld, variables: &[(&str, &str)]) -> Arc<IncidentsDomainState> {
    let variables = variables.iter().copied();
    let env = EnvSource::from_pairs(variables.chain([("ENCRYPTION_SECRET", SECRET)]));
    w.live = Arc::new(LiveNotificationDispatcher::clone(&w.live).with_env(env.clone()));
    let server = w.state();
    server.set_public_base_url("https://oneuptime.example.com");
    server.set_twilio_accounts(Arc::new(PgTwilioAccounts::new(w.pool.clone(), env)));
    server
}

/// An incident that pages by `policy`, and the call to Bob about it.
async fn call_to_bob(w: &OnCallWorld, twilio: &Twilio, policy: Uuid) -> TestResult<(Uuid, Asked)> {
    let incident = w
        .open(Kind::Incident, Severity::Critical, &[policy])
        .await?;
    w.wait_for_people(Kind::Incident, incident, 1).await?;
    w.person_page_job(5).await?;
    Ok((incident, twilio.the_call_to(BOB)?))
}

/// The address takes a key that the account signed which placed the call, wherever that account is
/// set up. A key that is posted twice is answered twice and counts once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_key_counts_when_the_account_that_called_signed_it() -> TestResult {
    let mut w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let twilio = Twilio::calling(&mut w, None).await?;
    let policy = w.policy("Primary", &[(&[BOB], 30), (&[CAT], 30)]).await?;
    let variables = [
        ("GLOBAL_TWILIO_ACCOUNT_SID", "AC2"),
        ("GLOBAL_TWILIO_AUTH_TOKEN", "token-2"),
        ("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+15550002222"),
    ];
    // The project's, for calls alone, whose list of other numbers has a word in it.
    let own = json!({
        "projectId": PROJECT, "name": "Calls", "slug": "calls", "providerType": "Twilio",
        "usedFor": "Calls", "isProjectDefault": false, "isProjectDefaultForSms": false,
        "isProjectDefaultForCalls": true, "failingNoticeSentToOwners": false,
        "twilioAccountSID": "AC3", "twilioAuthToken": "token-3",
        "twilioPrimaryPhoneNumber": "+15550003333",
        "twilioSecondaryPhoneNumbers": "+15550004444, front desk",
    });
    for (account, variables) in [
        (SAVED, &[][..]),
        (("AC2", "token-2"), &variables),
        (("AC3", "token-3"), &[]),
    ] {
        if account.0 == "AC3" {
            written(&w.pool, "ProjectCallSMSConfig", own.clone()).await?;
        }
        let server = server_with(&mut w, variables);
        let (incident, call) = call_to_bob(&w, &twilio, policy).await?;
        assert_eq!(call.account, account.0);

        let forbidden = (StatusCode::FORBIDDEN, "Forbidden".to_string());
        for another in [(account.0, "another-token"), ("AC9", account.1)] {
            let answer = press(&server, &call.script, "1", another).await?;
            assert_eq!(answer, forbidden, "{another:?}");
        }
        let acknowledged = || w.moved_by(Kind::Incident, incident, State::Acknowledged);
        let moved = acknowledged().await?;
        assert!(moved.is_empty(), "{account:?}: {moved:?}");

        let thanks = Heard::by(None, &["You have acknowledged this incident. Good bye"]);
        for posted in ["once", "again"] {
            let (status, said) = press(&server, &call.script, "1", account).await?;
            assert_eq!(status, StatusCode::OK, "{account:?}, {posted}: {said}");
            assert_eq!(Heard::from_script(&said)?, thanks, "{account:?}, {posted}");
            let moved = acknowledged().await?;
            assert_eq!(moved, [Some(BOB)], "{account:?}, {posted}");
        }
    }
    Ok(())
}

/// A key that does nothing is asked about again, twice at most. The addresses that the call is
/// given then take the next key as the first one does, and a page is escalated once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_key_after_a_wrong_one_counts() -> TestResult {
    let mut w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let twilio = Twilio::calling(&mut w, None).await?;
    let policy = w.policy("Primary", &[(&[BOB], 30), (&[CAT], 30)]).await?;
    let server = server_with(&mut w, &[]);
    let (incident, call) = call_to_bob(&w, &twilio, policy).await?;

    let asked_again = [
        "That key does nothing.",
        QUESTION,
        "You did not press a key, so this incident is not acknowledged. Good bye.",
    ];
    let mut script = call.script;
    for _ in 0..2 {
        let (_, said) = press(&server, &script, "7", SAVED).await?;
        assert_eq!(Heard::from_script(&said)?, Heard::by(None, &asked_again));
        script = said;
    }
    for (key, says) in [
        (
            "7",
            "That key does nothing, so this incident is not acknowledged. Good bye.",
        ),
        (
            "2",
            "You escalated this incident. The policy is now paging Level 2 of 2: Cat Stevens. Good bye.",
        ),
        (
            "2",
            "You escalated it already, so this policy will not page you again for it. Good bye.",
        ),
    ] {
        let (_, said) = press(&server, &script, key, SAVED).await?;
        assert_eq!(Heard::from_script(&said)?, Heard::by(None, &[says]));
        assert!(!said.contains("<Gather"), "{said}");
    }
    w.wait_for_people(Kind::Incident, incident, 1).await?;
    w.settle().await;
    let paged = w.people_notified(Kind::Incident, incident).await?;
    assert_eq!(paged, ["Cat"]);
    let moved = w.moved_by(Kind::Incident, incident, State::Acknowledged);
    assert!(moved.await?.is_empty());
    Ok(())
}

/// While the accounts cannot be read nobody knows whose key it is. That is an error of the server,
/// and OneUptime Health does not count it with the keys that somebody else sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_key_that_cannot_be_checked_is_an_error_and_not_refused() -> TestResult {
    let mut w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let twilio = Twilio::calling(&mut w, None).await?;
    let policy = w.policy("Primary", &[(&[BOB], 30)]).await?;
    let server = server_with(&mut w, &[]);
    let (incident, call) = call_to_bob(&w, &twilio, policy).await?;
    for table in ["ProjectCallSMSConfig", "GlobalConfig"] {
        let away = format!(r#"ALTER TABLE "{table}" RENAME TO "away""#);
        run_sql(&w.pool, away).await?;
        let (status, said) = press(&server, &call.script, "1", SAVED).await?;
        let is_an_error = status == StatusCode::SERVICE_UNAVAILABLE;
        assert!(is_an_error, "{table}: {status} {said}");
        let back = format!(r#"ALTER TABLE "away" RENAME TO "{table}""#);
        run_sql(&w.pool, back).await?;
    }
    let (status, said) = press(&server, &call.script, "1", SAVED).await?;
    assert_eq!(status, StatusCode::OK, "{said}");
    let moved = w.moved_by(Kind::Incident, incident, State::Acknowledged);
    assert_eq!(moved.await?, [Some(BOB)]);

    let health = &server.twilio_callback_health;
    let health = health.snapshot(Utc::now(), Some(w.cache.as_ref())).await;
    let keys = health.get(&TwilioCallbackKey::Keypad).ok_or("not read")?;
    assert_eq!(keys.refused_count, 0, "{keys:?}");
    assert!(keys.last_accepted_at.is_some(), "{keys:?}");
    Ok(())
}

/// Twilio's requests are checked with each account of the project that has what it needs to send,
/// whatever the project sends through now.
#[tokio::test]
async fn every_account_that_can_send_is_one_that_can_sign() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let mut expected = Vec::new();
    for (sid, provider, used_for, number, sms_numbers, is_one) in [
        ("AC1", "Twilio", "Calls and SMS", "+15550001111", "", true),
        ("AC2", "Twilio", "SMS only", "", "+15550002222", true),
        // The API stores the shorter names too.
        ("AC3", "Twilio", "SMS", "", "+15550003333", true),
        ("AC4", "Twilio", "Calls", "+15550004444", "", true),
        ("AC5", "Twilio", "SMS only", "", "", false),
        ("AC6", "Twilio", "Calls only", "", "+15550006666", false),
        ("", "Twilio", "Calls and SMS", "+15550007777", "", false),
        ("AC8", "Telnyx", "Calls and SMS", "+15550008888", "", false),
    ] {
        let account = json!({
            "projectId": PROJECT, "name": sid, "slug": sid, "providerType": provider,
            "usedFor": used_for, "isProjectDefault": false, "isProjectDefaultForSms": false,
            "isProjectDefaultForCalls": false, "failingNoticeSentToOwners": false,
            "twilioAccountSID": sid, "twilioAuthToken": "token",
            "twilioPrimaryPhoneNumber": number, "twilioSmsPhoneNumbers": sms_numbers,
        });
        written(&w.pool, "ProjectCallSMSConfig", account).await?;
        expected.extend(is_one.then_some(sid));
    }
    let accounts = PgTwilioAccounts::new(w.pool.clone(), EnvSource::new());
    let found = accounts.project_accounts(&PROJECT.to_string()).await?;
    let mut found: Vec<&str> = found.iter().map(|found| &*found.account_sid).collect();
    found.sort_unstable();
    assert_eq!(found, expected);
    for project in [Uuid::new_v4().to_string(), "no-id".to_string()] {
        let found = accounts.project_accounts(&project).await?;
        assert!(found.is_empty(), "{project}: {found:?}");
    }
    let printed = format!("{accounts:?}");
    assert_eq!(printed, "PgTwilioAccounts { .. }");
    Ok(())
}
