//! Notifications of a page that did not go out at the first try (#17752): the mail server was
//! away, a setting could not be read, OneUptime was stopped while they were on their way. Each is
//! sent again for as long as its page waits for an answer.

use crate::failed_starts_pg::{open, run_sql, show, world};
use crate::on_call_world::{
    signed_in, without_links, Kind, OnCallWorld, Refusal, Severity, State, TestResult, ADA, BOB,
    CAT, DAN, PROJECT,
};
use axum::body::Body;
use axum::http::{Request, StatusCode, Uri};
use axum::{Json, Router};
use chrono::Utc;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::{UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::pg::PgIncidentsStore;
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, NotificationDispatcher, SystemClock,
    UnconfiguredAiDraftProvider, UnconfiguredTranscriptProvider,
};
use ou_notifications::another_try::DATABASE_NOT_READ;
use ou_notifications::email::EmailError;
use ou_notifications::messaging_push::{TelegramClient, WhatsAppClient};
use ou_notifications::rules::OnCallRuleClaimInFlight;
use ou_notifications::saved_telephony::save_server_telephony;
use ou_notifications::slack::SlackClient;
use parking_lot::Mutex;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

/// How the line of a notification begins that nobody took yet.
const NOT_SENT_YET: &str =
    "Not sent yet. OneUptime tries again until the page is answered. Last try: ";

/// The same for one that was handed over without an answer.
const NOT_KNOWN_YET: &str = "It is not known whether this arrived. OneUptime sends it again until the page is answered. Last try: ";

const AWAY: &str = "The mail server did not answer.";

fn away() -> EmailError {
    EmailError::Transport(AWAY.to_string())
}

/// The mail server was given the whole email, and the connection broke before it answered.
fn silent() -> EmailError {
    EmailError::Unanswered(AWAY.to_string())
}

/// The mail server knows nobody at this address.
fn refuses() -> EmailError {
    EmailError::Smtp {
        response_code: Some(550),
        response: "550 5.1.1 No such user".to_string(),
        message: "550 5.1.1 No such user".to_string(),
        refused_inline_images: false,
    }
}

/// Where the only notification about the incident stands, and what its line says.
async fn notification(w: &OnCallWorld, incident: Uuid) -> TestResult<(String, String)> {
    let mut all: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "status", "statusMessage" FROM "UserOnCallLogTimeline"
           WHERE "triggeredByIncidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(incident)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(all.len(), 1, "{all:?}");
    Ok(all.remove(0))
}

/// Runs the job that looks after pages as if `minutes` had passed: it goes by the clock of the
/// database, so every notification is made as much older.
async fn run_the_job(w: &OnCallWorld, minutes: i32) -> TestResult {
    sqlx::query(
        r#"UPDATE "UserOnCallLogTimeline"
           SET "createdAt" = "createdAt" - make_interval(mins => $1),
               "updatedAt" = "updatedAt" - make_interval(mins => $1)"#,
    )
    .bind(minutes)
    .execute(&w.pool)
    .await?;
    w.person_page_job(0).await
}

/// The mail server is away longer than an email is tried for, or does not say whether it took
/// one: the page's line says that it is sent again, and why, and once the server is back it goes
/// out, once.
#[tokio::test]
async fn an_email_goes_out_once_when_the_mail_server_is_back() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let cases: [(Uuid, &str, Refusal, &str); 2] = [
        (ADA, "ada", away, NOT_SENT_YET),
        (BOB, "bob", silent, NOT_KNOWN_YET),
    ];
    for (person, name, refusal, says) in cases {
        let policy = w.policy(name, &[(&[person], 60)]).await?;
        w.mail.refuse(Some(refusal));
        let refused = w.mail.refused();
        let incident = open(&w, Kind::Incident, policy).await?;
        let waits = ("Sending".to_string(), format!("{says}{AWAY}"));
        assert_eq!(notification(&w, incident).await?, waits);
        // It is tried again after a minute, not before.
        for (minutes, tried) in [(0, 1), (1, 2)] {
            run_the_job(&w, minutes).await?;
            assert_eq!(w.mail.refused(), refused + tried, "{name}, {minutes}");
            assert_eq!(notification(&w, incident).await?, waits);
        }

        w.mail.refuse(None);
        for minutes in [2, 10, 60] {
            run_the_job(&w, minutes).await?;
            assert_eq!(w.mail.read_by(name).len(), 1, "{name}, {minutes}");
        }
        assert_eq!(notification(&w, incident).await?.0, "Sent");
        // Nobody is at it any more when the next one is opened.
        w.move_to(Kind::Incident, incident, State::Resolved, &signed_in(CAT))
            .await?;
    }
    Ok(())
}

/// What a mail server says no to is over at once.
#[tokio::test]
async fn an_email_that_was_refused_for_good_is_not_sent_again() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 60)]).await?;
    w.mail.refuse(Some(refuses));
    let incident = open(&w, Kind::Incident, policy).await?;
    let is_over = ("Error".to_string(), "550 5.1.1 No such user".to_string());
    assert_eq!(notification(&w, incident).await?, is_over);
    for minutes in [1, 60] {
        run_the_job(&w, minutes).await?;
        assert_eq!(w.mail.refused(), 1, "{minutes}");
    }
    assert_eq!(notification(&w, incident).await?, is_over);
    Ok(())
}

/// The first minutes count most: each wait is a quarter of the time since the first try, and a
/// quarter of an hour at most. What may have arrived already comes again less and less often.
#[tokio::test]
async fn each_try_waits_longer_than_the_one_before() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 60)]).await?;
    open(&w, Kind::Incident, policy).await?;
    let mut sent = w.mail.sent().len();
    assert_eq!(sent, 1);
    let not_sent = format!("{NOT_SENT_YET}{AWAY}");
    let not_known = format!("{NOT_KNOWN_YET}{AWAY}");
    let cut_off = "Sending email to ada@oncall.example.com.".to_string();
    // The line, for how many minutes it was tried, how many seconds ago the last try was, and
    // whether the next one is due.
    for (line, tried_for, seconds_ago, is_due) in [
        (&not_sent, 0, 30, false),
        (&not_sent, 0, 61, true),
        (&not_sent, 40, 9 * 60, false),
        (&not_sent, 40, 11 * 60, true),
        (&not_sent, 600, 14 * 60, false),
        (&not_sent, 600, 16 * 60, true),
        (&cut_off, 0, 30, false),
        (&cut_off, 0, 61, true),
        (&not_known, 0, 30, false),
        (&not_known, 0, 61, true),
        (&not_known, 120, 118 * 60, false),
        (&not_known, 120, 121 * 60, true),
    ] {
        sqlx::query(
            r#"UPDATE "UserOnCallLogTimeline"
               SET "status" = 'Sending', "statusMessage" = $1,
                   "updatedAt" = now() - make_interval(secs => $3),
                   "createdAt" = now() - make_interval(mins => $2, secs => $3)"#,
        )
        .bind(line)
        .bind(tried_for)
        .bind(f64::from(seconds_ago))
        .execute(&w.pool)
        .await?;
        w.person_page_job(0).await?;
        sent += usize::from(is_due);
        assert_eq!(
            w.mail.sent().len(),
            sent,
            "{line} Tried for {tried_for} minutes, {seconds_ago} seconds ago."
        );
    }
    Ok(())
}

/// A minute after its first try, nobody needs a notification any more: it is not sent again, and
/// its line says why.
#[tokio::test]
async fn nothing_is_sent_again_once_nobody_needs_it() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    w.mail.refuse(Some(away));
    let mut waiting = Vec::new();
    for because in [
        "the page was answered",
        "the incident is acknowledged",
        "the incident is resolved",
        "the incident is deleted",
        "the person is no longer a member of the project",
        "this way to reach the person is no longer set up",
        "OneUptime tried for a day",
    ] {
        let person = match because {
            "the person is no longer a member of the project" => BOB,
            "this way to reach the person is no longer set up" => DAN,
            _ => ADA,
        };
        let policy = w.policy(because, &[(&[person], 60)]).await?;
        let incident = open(&w, Kind::Incident, policy).await?;
        assert_eq!(
            notification(&w, incident).await?,
            ("Sending".to_string(), format!("{NOT_SENT_YET}{AWAY}")),
            "{because}"
        );
        let moved = match because {
            "the page was answered" => Some((State::Acknowledged, ADA)),
            "the incident is acknowledged" => Some((State::Acknowledged, CAT)),
            "the incident is resolved" => Some((State::Resolved, CAT)),
            _ => None,
        };
        if let Some((state, by)) = moved {
            w.move_to(Kind::Incident, incident, state, &signed_in(by))
                .await?;
        }
        waiting.push((incident, because));
    }
    w.leave_project(BOB).await?;
    run_sql(
        &w,
        &format!(
            r#"UPDATE "UserEmail" SET "isVerified" = false WHERE "userId" = '{DAN}';
               UPDATE "Incident" SET "deletedAt" = now() WHERE "_id" = '{}';
               UPDATE "UserOnCallLogTimeline" SET "createdAt" = now() - interval '25 hours'
               WHERE "triggeredByIncidentId" = '{}'"#,
            waiting[3].0, waiting[6].0
        ),
    )
    .await?;
    w.settle().await;
    w.mail.refuse(None);

    for minutes in [1, 10] {
        run_the_job(&w, minutes).await?;
        assert!(w.mail.people().is_empty(), "{:?}", w.mail.people());
        for (incident, because) in &waiting {
            assert_eq!(
                notification(&w, *incident).await?,
                (
                    "Error".to_string(),
                    format!("Not sent, and not tried again because {because}. Last try: {AWAY}")
                )
            );
        }
    }
    Ok(())
}

/// A server is killed while it sends an email, before the mail service has it or right after: the
/// next one sends it a minute later, not after a quarter of an hour, and once. That one comes
/// twice is better than that none does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_a_killed_server_was_sending_goes_out_a_minute_later() -> TestResult {
    for is_taken in [false, true] {
        let w = Arc::new(ou_testkit::or_skip!(OnCallWorld::new().await?));
        w.notify(ADA, 10).await?;
        let policy = w.policy("Payments", &[(&[ADA], 60)]).await?;
        let incident = open(&w, Kind::Incident, policy).await?;
        assert_eq!(w.mail.people(), ["ada"]);

        let mail_service = if is_taken {
            &w.mail.receipts
        } else {
            &w.mail.mail_service
        };
        let silence = Arc::clone(mail_service).write_owned().await;
        let server = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let job = {
            let w = Arc::clone(&w);
            async move { w.start_person_page_job(11).await }
        };
        server.spawn(job).await??;
        let is_sending = || {
            if is_taken {
                w.mail.sent().len() == 2
            } else {
                w.mail.in_hand() == 1
            }
        };
        tokio::time::timeout(Duration::from_secs(20), async {
            while !is_sending() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
        // Until it is gone, a connection that it opened still answers, and then breaks.
        let is_gone = move || server.shutdown_timeout(Duration::from_secs(20));
        tokio::task::spawn_blocking(is_gone).await?;
        on_their_way::finish().await;
        drop(silence);

        let sent = w.mail.sent().len();
        for (minutes, again) in [(0, 0), (1, 1), (10, 1)] {
            run_the_job(&w, minutes).await?;
            assert_eq!(w.mail.sent().len(), sent + again, "{is_taken}, {minutes}");
        }
        assert_eq!(
            w.people_notified(Kind::Incident, incident).await?,
            ["Ada", "Ada"],
            "{is_taken}"
        );
    }
    Ok(())
}

/// The database stored the claim of a rule and its notification, and its answer was lost: the
/// rule runs again, and what it wrote at first is not sent beside that.
#[tokio::test]
async fn a_notification_stored_without_an_answer_goes_out_once() -> TestResult {
    for minutes_ago in [0, 2] {
        let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
        w.notify(ADA, 10).await?;
        let policy = w.policy("Payments", &[(&[ADA], 60)]).await?;
        let incident = open(&w, Kind::Incident, policy).await?;
        assert_eq!(w.mail.people(), ["ada"]);

        let claimed_at = Utc::now() - chrono::Duration::minutes(minutes_ago);
        let (page, rule): (Uuid, Uuid) = sqlx::query_as(
            r#"SELECT page."_id", rule."_id" FROM "UserOnCallLog" page
               JOIN "UserNotificationRule" rule ON rule."userId" = page."userId"
               WHERE page."triggeredByIncidentId" = $1 AND rule."notifyAfterMinutes" = 10
                 AND rule."incidentSeverityId" = $2"#,
        )
        .bind(incident)
        .bind(Kind::Incident.severity(Severity::Critical))
        .fetch_one(&w.pool)
        .await?;
        sqlx::query(
            r#"UPDATE "UserOnCallLog"
               SET "executedNotificationRules" = "executedNotificationRules" || jsonb_build_object($2::text, $3::text)
               WHERE "_id" = $1"#,
        )
        .bind(page)
        .bind(rule)
        .bind(claimed_at.to_rfc3339())
        .execute(&w.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserOnCallLogTimeline" ("version", "projectId", "userId",
                   "userNotificationLogId", "userNotificationRuleId", "onCallDutyPolicyId",
                   "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
                   "userNotificationEventType", "triggeredByIncidentId", "status",
                   "statusMessage", "userEmailId", "createdAt", "updatedAt")
               SELECT 1, "projectId", "userId", "userNotificationLogId", $1, "onCallDutyPolicyId",
                   "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
                   "userNotificationEventType", "triggeredByIncidentId", 'Sending',
                   'Sending email to ada@oncall.example.com.', "userEmailId", $2, $2
               FROM "UserOnCallLogTimeline""#,
        )
        .bind(rule)
        .bind(claimed_at)
        .execute(&w.pool)
        .await?;
        let owed = OnCallRuleClaimInFlight {
            claim_key: rule.to_string(),
            rule_id: rule.to_string(),
            claimed_at_ms: claimed_at.timestamp_millis(),
            owed: true,
        };
        owed.keep(w.cache.as_ref(), page).await;

        for minutes in [11, 12] {
            w.person_page_job(minutes).await?;
            assert_eq!(w.mail.people(), ["ada", "ada"], "{minutes_ago}, {minutes}");
        }
        run_the_job(&w, 5).await?;
        assert_eq!(w.mail.people(), ["ada", "ada"], "{minutes_ago}");
    }
    Ok(())
}

/// A server that sends a notification for longer than a minute does not send it a second time
/// beside the first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_is_still_on_its_way_is_not_sent_beside_itself() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 60)]).await?;
    let silence = Arc::clone(&w.mail.mail_service).write_owned().await;
    w.open(Kind::Incident, Severity::Critical, &[policy])
        .await?;
    tokio::time::timeout(Duration::from_secs(20), async {
        while w.mail.in_hand() == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    run_sql(
        &w,
        r#"UPDATE "UserOnCallLogTimeline" SET "createdAt" = now() - interval '5 minutes',
               "updatedAt" = now() - interval '5 minutes'"#,
    )
    .await?;
    w.start_person_page_job(0).await?;
    drop(silence);
    w.settle().await;
    assert_eq!(w.mail.people(), ["ada"]);
    Ok(())
}

/// Twilio, Meta, Telegram and Slack at one address, which take every message: the paths they were
/// asked at.
async fn providers(asked: &Arc<Mutex<Vec<String>>>) -> TestResult<String> {
    let asked = Arc::clone(asked);
    let app = Router::new().fallback(move |uri: Uri| {
        asked.lock().push(uri.path().to_string());
        let channel = if uri.path().ends_with("/conversations.open") {
            json!({ "id": "D1" })
        } else {
            json!("D1")
        };
        async move {
            Json(json!({
                "sid": "SM1", "status": "queued", "messages": [{ "id": "wamid.1" }],
                "ok": true, "result": { "message_id": 7 }, "channel": channel, "ts": "1.1",
            }))
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok(base)
}

/// Whether a provider is asked for a message at `path`.
fn is_a_message(path: &str) -> bool {
    [
        "/Messages.json",
        "/Calls.json",
        "/messages",
        "/sendMessage",
        "/chat.postMessage",
    ]
    .iter()
    .any(|end| path.ends_with(end))
}

/// Has Ada paged about critical incidents through a method of `table` only.
async fn page_ada_through(w: &OnCallWorld, table: &str, rule_column: &str) -> TestResult {
    let (columns, values) = match table {
        "UserTelegram" => (r#""verificationCode", "telegramChatId""#, "'123456', '42'"),
        "UserSlack" => (r#""slackUserId""#, "'U1'"),
        _ => (r#""verificationCode", "phone""#, "'123456', '+14155550100'"),
    };
    let severity = Kind::Incident.severity(Severity::Critical);
    let method = Uuid::new_v4();
    run_sql(
        w,
        &format!(
            r#"DELETE FROM "UserNotificationRule" WHERE "userId" = '{ADA}';
               INSERT INTO "{table}" ("_id", "version", "projectId", "userId", "isVerified", {columns})
               VALUES ('{method}', 1, '{PROJECT}', '{ADA}', true, {values});
               INSERT INTO "UserNotificationRule" ("version", "projectId", "userId", "ruleType",
                   "incidentSeverityId", "{rule_column}", "notifyAfterMinutes", "isOptOut")
               VALUES (1, '{PROJECT}', '{ADA}', 'When incident on-call policy is executed',
                   '{severity}', '{method}', 0, false);"#
        ),
    )
    .await
}

/// The database fails just after a page's notification was written: whichever settings the sender
/// reads then, its line says so in OneUptime's words, and the message goes out a minute later,
/// once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_goes_out_once_its_settings_can_be_read() -> TestResult {
    let mut w = ou_testkit::or_skip!(world().await?);
    let account = json!({
        "twilioAccountSID": "AC1", "twilioAuthToken": "secret-1",
        "twilioPrimaryPhoneNumber": "+15550001111",
    });
    save_server_telephony(&w.pool, &account).await?;
    run_sql(
        &w,
        &format!(
            r#"UPDATE "GlobalConfig" SET "metaWhatsAppAccessToken" = 'token',
                   "metaWhatsAppPhoneNumberId" = '1', "telegramBotToken" = 'token';
               UPDATE "Project" SET "enableSmsNotifications" = true,
                   "enableCallNotifications" = true, "enableWhatsAppNotifications" = true,
                   "enableTelegramNotifications" = true;
               INSERT INTO "WorkspaceProjectAuthToken" ("version", "projectId", "workspaceType",
                   "authToken", "workspaceProjectId", "miscData")
               VALUES (1, '{PROJECT}', 'Slack', 'xoxb-1', 'T1', '{{}}')"#
        ),
    )
    .await?;
    let asked: Arc<Mutex<Vec<String>>> = Arc::default();
    let base = providers(&asked).await?;
    let live = w.live.as_ref().clone();
    w.live = Arc::new(
        live.with_twilio_base_url(&base)
            .with_whatsapp_client(WhatsAppClient::new(&base))
            .with_telegram_client(TelegramClient::new(&base))
            .with_slack_client(SlackClient::new(&base, false)),
    );
    let policy = w.policy("Payments", &[(&[ADA], 60)]).await?;

    for (method, rule_column, unread) in [
        ("UserSMS", "userSmsId", "Project"),
        ("UserSMS", "userSmsId", "ProjectCallSMSConfig"),
        ("UserSMS", "userSmsId", "GlobalConfig"),
        ("UserCall", "userCallId", "GlobalConfig"),
        ("UserWhatsApp", "userWhatsAppId", "GlobalConfig"),
        ("UserTelegram", "userTelegramId", "GlobalConfig"),
        ("UserSlack", "userSlackId", "WorkspaceProjectAuthToken"),
    ] {
        let what = format!("{method} without {unread}");
        page_ada_through(&w, method, rule_column).await?;
        run_sql(
            &w,
            &format!(
                r#"CREATE FUNCTION away.go_away() RETURNS trigger LANGUAGE plpgsql AS
                   $$ BEGIN CREATE TABLE away."{unread}" (); RETURN NULL; END $$;
                   CREATE TRIGGER go_away AFTER INSERT ON "UserOnCallLogTimeline"
                   FOR EACH STATEMENT EXECUTE FUNCTION away.go_away()"#
            ),
        )
        .await?;
        let incident = open(&w, Kind::Incident, policy).await?;
        let (status, line) = notification(&w, incident).await?;
        assert_eq!(status, "Sending", "{what}: {line}");
        assert_eq!(line, format!("{NOT_SENT_YET}{DATABASE_NOT_READ}"), "{what}");
        run_sql(&w, "DROP FUNCTION away.go_away() CASCADE").await?;
        show(&w, unread).await?;

        asked.lock().clear();
        for minutes in [1, 10] {
            run_the_job(&w, minutes).await?;
            let asked: Vec<String> = asked.lock().clone();
            let messages = asked.iter().filter(|path| is_a_message(path)).count();
            assert_eq!(messages, 1, "{what}, {minutes}: {asked:?}");
        }
        assert_eq!(notification(&w, incident).await?.0, "Sent", "{what}");
    }
    Ok(())
}

/// The incident's feed says once that the page could not go out this way, and that it did after
/// all.
#[tokio::test]
async fn the_feed_tells_of_the_first_failure_and_of_the_try_that_went_out() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 60)]).await?;
    w.mail.refuse(Some(away));
    let incident = open(&w, Kind::Incident, policy).await?;
    w.settle().await;
    let last = async || {
        let feed = w.feed(Kind::Incident, incident).await?;
        let last = feed.last().map(|entry| without_links(entry));
        TestResult::Ok((feed.len(), last.unwrap_or_default()))
    };
    let (entries, failed) = last().await?;
    assert!(
        failed.starts_with(
            "On-call policy **Payments** could not page **Ada Lovelace** via email at **"
        ),
        "{failed}"
    );
    run_the_job(&w, 1).await?;
    assert_eq!(last().await?, (entries, failed));

    w.mail.refuse(None);
    run_the_job(&w, 2).await?;
    let (now, sent) = last().await?;
    assert_eq!(now, entries + 1, "{sent}");
    assert!(
        sent.starts_with("On-call policy **Payments** is paging **Ada Lovelace** via email at **"),
        "{sent}"
    );
    Ok(())
}

/// The feed says that Ada is paged before it says that she could not be, also when the mail server
/// refuses the email sooner than the first is written: one that is tried again, and one that is
/// not.
#[tokio::test]
async fn the_feed_tells_of_the_page_before_its_failure() -> TestResult {
    for refusal in [away, refuses] {
        let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
        let slowly = r#"CREATE FUNCTION slowly() RETURNS trigger LANGUAGE plpgsql AS
                $$ BEGIN PERFORM pg_sleep(1); RETURN NEW; END $$;
            CREATE TRIGGER slowly BEFORE UPDATE ON "OnCallDutyPolicyExecutionLogTimeline"
                FOR EACH ROW WHEN (NEW."status" = 'Notification Sent') EXECUTE FUNCTION slowly();"#;
        run_sql(&w, slowly).await?;
        let policy = w.policy("Payments", &[(&[ADA], 60)]).await?;
        w.mail.refuse(Some(refusal));
        let incident = open(&w, Kind::Incident, policy).await?;
        let feed = w.feed(Kind::Incident, incident).await?;
        let feed: Vec<String> = feed.iter().map(|entry| without_links(entry)).collect();
        let [.., page, failure] = feed.as_slice() else {
            return Err(format!("{feed:?}").into());
        };
        assert!(page.contains(" is paging **Ada Lovelace** "), "{feed:#?}");
        assert!(
            failure.contains(" could not page **Ada Lovelace** via email "),
            "{feed:#?}"
        );
    }
    Ok(())
}

/// Ada sends herself a test page.
pub(crate) async fn send_ada_a_test_page(w: &OnCallWorld) -> TestResult {
    let members = InMemoryAuthResolver::new("sent-again-test");
    members.add_project(ProjectAuthState {
        project_id: PROJECT.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    members.set_user_global_permissions(
        ADA.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![PROJECT.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    members.set_user_tenant_permissions(
        ADA.to_string(),
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = members.sign_user_jwt(&UserSessionClaims {
        user_id: ADA.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let state = IncidentsDomainState::new(
        Arc::new(members),
        Arc::new(PgIncidentsStore::new(w.pool.clone())),
        Arc::clone(&w.store),
        Arc::new(UnconfiguredAiDraftProvider),
        Arc::new(UnconfiguredTranscriptProvider),
        Arc::clone(&w.live) as Arc<dyn NotificationDispatcher>,
        "sent-again-test",
        Arc::new(SystemClock),
        IncidentsSharedParts::in_process(),
    );
    let test = json!({
        "userId": ADA, "recordKind": "Incident",
        "severityId": Kind::Incident.severity(Severity::Critical),
    });
    let request = Request::post("/on-call-test-page/page-person")
        .header(HEADER_PROJECT_ID, PROJECT.to_string())
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(test.to_string()))?;
    let answer = ou_domain_incidents::build_router(state)
        .oneshot(request)
        .await?;
    assert_eq!(answer.status(), StatusCode::OK);
    Ok(())
}

/// Whoever sends a test page sees at once what is wrong: it is not sent again.
#[tokio::test]
async fn a_test_page_that_does_not_go_out_says_so_at_once() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    w.mail.refuse(Some(away));
    send_ada_a_test_page(&w).await?;
    w.settle().await;
    let refused = w.mail.refused();
    let lines: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "status", "statusMessage" FROM "UserOnCallLogTimeline"
           WHERE "userNotificationEventType" = 'Test Page'"#,
    )
    .fetch_all(&w.pool)
    .await?;
    assert!(!lines.is_empty() && refused > 0, "{lines:?}");
    for (status, line) in lines {
        assert_eq!((status.as_str(), line.as_str()), ("Error", AWAY));
    }
    run_the_job(&w, 5).await?;
    assert_eq!(w.mail.refused(), refused);
    Ok(())
}
