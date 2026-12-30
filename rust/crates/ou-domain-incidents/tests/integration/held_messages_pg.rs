//! A project's limit on the SMS messages and calls that its pages send one person (#14381): in a
//! storm so many go out, the rest is held, and one summary tells of it. Whatever goes wrong
//! meanwhile, nothing that was held is lost: the last tests here take away a server, a number, the
//! limit's own tables, and one after the other every answer of the database. A local server stands
//! in for Twilio.

use crate::blocked_project_pages_pg::written;
use crate::on_call_world::{
    run_sql, signed_in, Kind, OnCallWorld, Severity, State, TestResult, ADA, BOB, CAT, DAN, FAY,
    PROJECT,
};
use crate::page_calls_pg::{speak_with, JOANNA};
use crate::state_taken_back_pg::take_back;
use axum::extract::{Form, State as Shared};
use axum::http::StatusCode;
use axum::{Json, Router};
use chrono::Utc;
use futures::future::try_join_all;
use ou_cache::testing::ValkeyAway;
use ou_cache::CacheBackend;
use ou_db_pg::InteractionProps;
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::policy_runs::user_on_call_pending::{
    execute_pending_user_on_call_logs, UserOnCallPendingDeps,
};
use ou_notifications::held_messages::LimitedChannel;
use ou_notifications::saved_telephony::save_server_telephony;
use ou_testkit::SilentRelay;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::{AssertSqlSafe, Connection, PgConnection};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::RwLock;
use uuid::Uuid;

const BOBS_PHONE: &str = "+14155550102";
const BOBS_NEW_PHONE: &str = "+14155550192";
const CATS_PHONE: &str = "+14155550103";

/// Why a message was held, in the limit of these tests.
const SMS_HELD: &str = "SMS held, as this person had reached the project's limit (2 in 5 min). ";

/// What it says until its summary is due.
const WAITS: &str = "It goes out in one summary soon after <then>.";

/// What the last try of a message came to that found no provider ([`provider_is_known`]).
const UNKNOWN_PROVIDER: &str = r#"Could not verify project SMS settings: error returned from database: relation "ProjectCallSMSConfig" does not exist"#;

/// What it says once its page went out itself.
const WENT_OUT_ITSELF: &str =
    "There was nothing else to sum up, so the page itself went out at <then>.";

/// What Twilio does with a message.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Answer {
    #[default]
    Takes,
    /// The number wants no messages: it would say so again.
    Refuses,
}

/// Stands in for Twilio.
#[derive(Debug, Clone, Default)]
struct Twilio {
    /// To which number each message went, and what it says. Of a call, its whole script.
    asked: Arc<Mutex<Vec<(String, String)>>>,
    answer: Arc<Mutex<Answer>>,
    /// Nobody gets an answer while this is taken.
    silence: Arc<RwLock<()>>,
}

async fn take(
    Shared(twilio): Shared<Twilio>,
    Form(message): Form<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let of = |name: &str| message.get(name).cloned();
    let words = of("Body").or(of("Twiml")).unwrap_or_default();
    let answer = *twilio.answer.lock();
    twilio
        .asked
        .lock()
        .push((of("To").unwrap_or_default(), words));
    let _answers = twilio.silence.read().await;
    match answer {
        Answer::Takes => (StatusCode::CREATED, Json(json!({ "sid": "SM1" }))),
        Answer::Refuses => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "code": 21610, "message": "Attempt to send to unsubscribed recipient" })),
        ),
    }
}

impl Twilio {
    async fn listen(&self) -> TestResult<String> {
        let app = Router::new().fallback(take).with_state(self.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move { axum::serve(listener, app).await });
        Ok(address)
    }

    /// What each message to `number` said, the first one first.
    fn sent_to(&self, number: &str) -> Vec<String> {
        let asked = self.asked.lock();
        let theirs = asked.iter().filter(|(to, _)| to == number);
        theirs.map(|(_, words)| without_letters(words)).collect()
    }
}

/// `text` without the letters of its short links, which are other ones each time.
fn without_letters(text: &str) -> String {
    let mut parts = text.split("/l/");
    let first = parts.next().unwrap_or_default().to_string();
    parts.fold(first, |said, rest| {
        said + "/l/" + rest.trim_start_matches(|c: char| c.is_ascii_alphanumeric())
    })
}

/// `line` without the moments that it names, and without the place in the database's own source
/// that an error of it ends with.
fn without_moments(line: &str) -> String {
    let line = line.rsplit_once(" at line ").map_or(line, |(line, _)| line);
    let parts: Vec<&str> = line.split(" UTC").collect();
    let Some((last, before)) = parts.split_last() else {
        return String::new();
    };
    let mut said = String::new();
    for part in before {
        let moment = part.len().saturating_sub("2026-12-29 14:05".len());
        said = said + &part[..moment] + "<then>";
    }
    said + last
}

/// Has the server send through Twilio's stand-in, and the project's pages send a person two SMS
/// messages and one call within five minutes.
async fn limit(w: &OnCallWorld) -> TestResult {
    let account = json!({
        "twilioAccountSID": "AC1", "twilioAuthToken": "secret-1",
        "twilioPrimaryPhoneNumber": "+15550001111",
    });
    save_server_telephony(&w.pool, &account).await?;
    let settings = r#"
        UPDATE "Project" SET
            "enableSmsNotifications" = true, "enableCallNotifications" = true,
            "limitOnCallSmsAndCalls" = true, "onCallSmsLimit" = 2, "onCallPhoneCallLimit" = 1;"#;
    run_sql(&w.pool, settings.to_string()).await
}

async fn world() -> TestResult<Option<(OnCallWorld, Twilio)>> {
    let twilio = Twilio::default();
    let address = twilio.listen().await?;
    let Some(w) = OnCallWorld::with_twilio(address).await? else {
        return Ok(None);
    };
    limit(&w).await?;
    Ok(Some((w, twilio)))
}

/// Verifies `number` as one of `person`.
async fn has_number(
    w: &OnCallWorld,
    person: Uuid,
    channel: LimitedChannel,
    number: &str,
) -> TestResult<Uuid> {
    let table = match channel {
        LimitedChannel::Sms => "UserSMS",
        LimitedChannel::Call => "UserCall",
    };
    let number = json!({
        "projectId": PROJECT, "userId": person, "phone": number, "isVerified": true,
        "verificationCode": "123456",
    });
    written(&w.pool, table, number).await
}

/// Has every page reach `person` at `number` too, `after_minutes`.
async fn reach(
    w: &OnCallWorld,
    person: Uuid,
    channel: LimitedChannel,
    number: &str,
    after_minutes: i32,
) -> TestResult<Uuid> {
    let column = match channel {
        LimitedChannel::Sms => "userSmsId",
        LimitedChannel::Call => "userCallId",
    };
    let number = has_number(w, person, channel, number).await?;
    sqlx::query(AssertSqlSafe(format!(
        r#"INSERT INTO "UserNotificationRule" ("version", "projectId", "userId", "ruleType",
               "incidentSeverityId", "alertSeverityId", "{column}", "notifyAfterMinutes", "isOptOut")
           SELECT 1, "projectId", "userId", "ruleType", "incidentSeverityId", "alertSeverityId",
                  $2, $3, false
           FROM "UserNotificationRule" WHERE "userId" = $1 AND "userEmailId" IS NOT NULL"#
    )))
    .bind(person)
    .bind(number)
    .bind(after_minutes)
    .execute(&w.pool)
    .await?;
    Ok(number)
}

/// Has no page email `person` any more.
async fn email_no_more(w: &OnCallWorld, person: Uuid) -> TestResult {
    run_sql(
        &w.pool,
        format!(r#"DELETE FROM "UserNotificationRule" WHERE "userId" = '{person}' AND "userEmailId" IS NOT NULL"#),
    )
    .await
}

/// Has nothing send an SMS message or a call, as nobody can read through which provider they go,
/// or puts that right.
async fn provider_is_known(w: &OnCallWorld, is_known: bool) -> TestResult {
    let (from, to) = match is_known {
        true => ("away", "ProjectCallSMSConfig"),
        false => ("ProjectCallSMSConfig", "away"),
    };
    let rename = format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#);
    run_sql(&w.pool, rename).await
}

/// Who was paged about the incident, the first one first.
async fn people_paged(w: &OnCallWorld, incident: Uuid) -> TestResult<Vec<String>> {
    let pages = w.pages(Kind::Incident, incident).await?;
    Ok(pages.into_iter().map(|page| page.person).collect())
}

/// Opens an incident or an alert that pages whom `policy` names, and waits until its messages
/// went out or are held.
async fn open(
    w: &OnCallWorld,
    (kind, severity): (Kind, Severity),
    policy: Uuid,
) -> TestResult<Uuid> {
    let record = w.open(kind, severity, &[policy]).await?;
    on_their_way::finish().await;
    Ok(record)
}

/// Opens as many incidents of low severity, one after the other.
async fn storm(w: &OnCallWorld, policy: Uuid, count: usize) -> TestResult<Vec<Uuid>> {
    let mut incidents = Vec::new();
    for _ in 0..count {
        incidents.push(open(w, (Kind::Incident, Severity::Low), policy).await?);
    }
    Ok(incidents)
}

/// As if `minutes` more had passed since everything until now.
async fn pass(w: &OnCallWorld, minutes: i32) -> TestResult {
    run_sql(
        &w.pool,
        format!(
            r#"UPDATE "UserOnCallLogTimeline" SET
                   "createdAt" = "createdAt" - make_interval(mins => {minutes}),
                   "updatedAt" = "updatedAt" - make_interval(mins => {minutes});
               UPDATE "ou_page_summaries" SET
                   "due_at" = "due_at" - make_interval(mins => {minutes}),
                   "begun_at" = "begun_at" - make_interval(mins => {minutes}),
                   "sent_at" = "sent_at" - make_interval(mins => {minutes})"#
        ),
    )
    .await
}

/// The same, and then the job runs that sends the summaries.
async fn after(w: &OnCallWorld, minutes: i32) -> TestResult {
    pass(w, minutes).await?;
    w.person_page_job(0).await
}

/// Where each SMS message or call about the record stands, and what it says of itself.
async fn messages(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Vec<(String, String)>> {
    let rows: Vec<(String, String)> = sqlx::query_as(AssertSqlSafe(format!(
        r#"SELECT "status", "statusMessage" FROM "UserOnCallLogTimeline"
           WHERE "{}" = $1 AND "userEmailId" IS NULL AND "deletedAt" IS NULL
           ORDER BY "createdAt""#,
        kind.triggered_by()
    )))
    .bind(record)
    .fetch_all(&w.pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(status, line)| (status, without_moments(&line)))
        .collect())
}

/// Where the only SMS message about each of `incidents` stands.
async fn statuses(w: &OnCallWorld, incidents: &[Uuid]) -> TestResult<Vec<String>> {
    let mut statuses = Vec::new();
    for incident in incidents {
        let mut messages = messages(w, Kind::Incident, *incident).await?;
        let (Some((status, _)), true) = (messages.pop(), messages.is_empty()) else {
            return Err(format!("not one message about {incident}").into());
        };
        statuses.push(status);
    }
    Ok(statuses)
}

/// A line of the log of SMS messages: its status, what it says of itself, its text, and what it
/// cost.
type Logged = (String, String, Option<String>, i32);

async fn logged(w: &OnCallWorld, incident: Uuid) -> TestResult<Vec<Logged>> {
    let lines: Vec<Logged> = sqlx::query_as(
        r#"SELECT "status", "statusMessage", "smsText", "smsCostInUSDCents" FROM "SmsLog"
           WHERE "incidentId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt", "_id""#,
    )
    .bind(incident)
    .fetch_all(&w.pool)
    .await?;
    Ok(lines
        .into_iter()
        .map(|(status, line, text, cost)| (status, without_moments(&line), text, cost))
        .collect())
}

/// Checks that all who look for `incident` read of its message that it is held, or what became of
/// it: on the notification, on Bob's page, on the step of the run that paged Bob, and in the log
/// of messages.
async fn assert_said_everywhere(
    w: &OnCallWorld,
    incident: Uuid,
    (status, line): (&str, &str),
) -> TestResult {
    let said = |status: &str| (status.to_string(), line.to_string());
    assert_eq!(messages(w, Kind::Incident, incident).await?, [said(status)]);
    let pages = w.pages(Kind::Incident, incident).await?;
    let pages: Vec<_> = pages
        .iter()
        .map(|page| without_moments(&page.message))
        .collect();
    assert_eq!(pages, [line]);
    let steps = w.lines(Kind::Incident, incident).await?;
    let steps: Vec<_> = steps
        .iter()
        .filter(|step| step.person.as_deref() == Some("Bob"))
        .map(|step| (step.status.clone(), without_moments(&step.message)))
        .collect();
    assert_eq!(steps, [said("Notification Sent")]);
    let logged = logged(w, incident).await?;
    assert_eq!(logged, [(status.to_string(), line.to_string(), None, 0)]);
    Ok(())
}

/// Checks that `text` is the summary of `what`, held for five minutes: the seconds a test takes
/// make them six.
fn assert_sums_up(text: &str, what: &str) {
    let is_after = |minutes| {
        text == format!(
            "OneUptime (Acme): {what} in the last {minutes} minutes. See them: https://oneuptime.example.com/l/"
        )
    };
    assert!(is_after(5) || is_after(6), "{text}");
}

/// Two messages go out and the rest is held, which everything says that somebody looks at, while
/// the emails go out as ever. Once the five minutes are over, one message tells of the rest, and
/// each of those says so. Then paging is as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_storm_is_two_messages_and_one_summary_of_the_rest() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    let policy = w.policy("Payments", &[(&[BOB], 60)]).await?;
    let incidents = storm(&w, policy, 5).await?;
    let texts = twilio.sent_to(BOBS_PHONE);
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(texts.iter().all(|text| text.contains("Checkout down")));
    assert_eq!(w.mail.read_by("bob").len(), 5);
    assert_eq!(
        statuses(&w, &incidents).await?,
        ["Sent", "Sent", "Held", "Held", "Held"]
    );
    let held = format!("{SMS_HELD}{WAITS}");
    for incident in &incidents[2..] {
        assert_said_everywhere(&w, *incident, ("Held", &held)).await?;
    }

    // Not a minute too early.
    after(&w, 4).await?;
    assert_eq!(twilio.sent_to(BOBS_PHONE).len(), 2);
    after(&w, 1).await?;
    let texts = twilio.sent_to(BOBS_PHONE);
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert_sums_up(&texts[2], "3 more incidents");
    let told = format!("{SMS_HELD}It went out at <then>, in one summary of 3 pages.");
    for incident in &incidents[2..] {
        assert_said_everywhere(&w, *incident, ("Sent in Summary", &told)).await?;
    }
    // The log has the summary itself too, with what it said.
    let summaries: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "status", "toNumber" FROM "SmsLog" WHERE "smsText" LIKE '%more incidents%'"#,
    )
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(
        summaries,
        [("Sending".to_string(), BOBS_PHONE.to_string())],
        "Twilio has yet to say that it arrived"
    );

    // It counts as the one message that it is.
    let next = storm(&w, policy, 2).await?;
    assert_eq!(statuses(&w, &next).await?, ["Sent", "Held"]);
    after(&w, 5).await?;
    after(&w, 5).await?;
    let sent = twilio.sent_to(BOBS_PHONE).len();
    let next = storm(&w, policy, 1).await?;
    assert_eq!(statuses(&w, &next).await?, ["Sent"]);
    assert_eq!(twilio.sent_to(BOBS_PHONE).len(), sent + 1);
    Ok(())
}

/// Nobody is limited in a project that did not ask for it.
#[tokio::test]
async fn nothing_is_held_where_nobody_turned_the_limit_on() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    let off = r#"UPDATE "Project" SET "limitOnCallSmsAndCalls" = DEFAULT"#;
    run_sql(&w.pool, off.to_string()).await?;
    reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    let policy = w.policy("Payments", &[(&[BOB], 60)]).await?;
    let incidents = storm(&w, policy, 4).await?;
    assert_eq!(statuses(&w, &incidents).await?, ["Sent"; 4]);
    assert_eq!(twilio.sent_to(BOBS_PHONE).len(), 4);
    Ok(())
}

/// Twelve incidents are opened at the same moment, and four servers look for summaries at the
/// same moment: as many messages go out as when they come one after the other, and one summary.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn servers_that_page_at_once_count_each_others_messages() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    let policy = w.policy("Payments", &[(&[BOB], 60)]).await?;
    let incidents = try_join_all(
        (0..12).map(|_| w.open(Kind::Incident, Severity::Low, std::slice::from_ref(&policy))),
    )
    .await?;
    on_their_way::finish().await;
    let mut statuses_now = statuses(&w, &incidents).await?;
    statuses_now.sort();
    assert_eq!(
        statuses_now,
        [["Held"; 10].as_slice(), &["Sent"; 2]].concat()
    );
    assert_eq!(twilio.sent_to(BOBS_PHONE).len(), 2);

    pass(&w, 5).await?;
    try_join_all((0..4).map(|_| w.person_page_job(0))).await?;
    let texts = twilio.sent_to(BOBS_PHONE);
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert!(
        texts[2].contains(": 10 more incidents in the last"),
        "{texts:?}"
    );
    let mut statuses_then = statuses(&w, &incidents).await?;
    statuses_then.sort();
    assert_eq!(
        statuses_then,
        [["Sent"; 2].as_slice(), &["Sent in Summary"; 10]].concat()
    );
    Ok(())
}

/// Each person has a limit of their own, and so has each channel.
#[tokio::test]
async fn everybody_and_every_channel_has_a_limit_of_its_own() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    reach(&w, BOB, LimitedChannel::Call, BOBS_NEW_PHONE, 0).await?;
    let of_bob = w.policy("Payments", &[(&[BOB], 60)]).await?;
    storm(&w, of_bob, 4).await?;
    assert_eq!(twilio.sent_to(BOBS_PHONE).len(), 2);
    assert_eq!(twilio.sent_to(BOBS_NEW_PHONE).len(), 1);

    reach(&w, CAT, LimitedChannel::Sms, CATS_PHONE, 0).await?;
    let of_both = w.policy("Checkout", &[(&[BOB, CAT], 60)]).await?;
    storm(&w, of_both, 2).await?;
    assert_eq!(twilio.sent_to(CATS_PHONE).len(), 2);
    assert_eq!(twilio.sent_to(BOBS_PHONE).len(), 2);
    Ok(())
}

/// The summary of calls is a call, and speaks the language of whom it wakes, as the account has a
/// voice for it.
#[tokio::test]
async fn the_summary_of_calls_is_a_call_in_their_language() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    speak_with(&w, Some(JOANNA)).await?;
    run_sql(
        &w.pool,
        format!(r#"UPDATE "User" SET "language" = 'de' WHERE "_id" = '{BOB}'"#),
    )
    .await?;
    reach(&w, BOB, LimitedChannel::Call, BOBS_PHONE, 0).await?;
    let policy = w.policy("Payments", &[(&[BOB], 60)]).await?;
    for kind in [Kind::Incident, Kind::Alert, Kind::Alert] {
        open(&w, (kind, Severity::Low), policy).await?;
    }
    after(&w, 5).await?;
    let calls = twilio.sent_to(BOBS_PHONE);
    assert_eq!(calls.len(), 2, "{calls:?}");
    let summary = "2 weitere Warnungen innerhalb von ";
    assert_eq!(calls[1].matches(summary).count(), 2, "{}", calls[1]);
    // No key answers more than one page.
    assert!(calls[0].contains("<Gather") && !calls[1].contains("<Gather"));
    Ok(())
}

/// Checks that the page about the record that was held went out itself: the notification that was
/// held says so, and another one was sent.
async fn assert_went_out_itself(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult {
    let went = messages(w, kind, record).await?;
    assert_eq!(went.len(), 2, "{went:?}");
    let itself = format!("{SMS_HELD}{WENT_OUT_ITSELF}");
    assert_eq!(went[0], ("Skipped".to_string(), itself));
    assert_eq!(went[1].0, "Sent");
    Ok(())
}

/// All that was held is about one incident: that is what goes out, with its links to answer it.
#[tokio::test]
async fn a_single_page_that_was_held_goes_out_as_itself() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    let policy = w.policy("Payments", &[(&[BOB], 60)]).await?;
    let incidents = storm(&w, policy, 3).await?;
    after(&w, 5).await?;
    let texts = twilio.sent_to(BOBS_PHONE);
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert!(
        texts[2]
            .starts_with("OneUptime: Low incident #3 in Acme: Checkout down. Ack or escalate: "),
        "{texts:?}"
    );
    assert_went_out_itself(&w, Kind::Incident, incidents[2]).await?;
    // Whoever answers it answers the page.
    w.move_to(
        Kind::Incident,
        incidents[2],
        State::Acknowledged,
        &signed_in(BOB),
    )
    .await?;
    after(&w, 5).await?;
    assert_eq!(twilio.sent_to(BOBS_PHONE).len(), 3);
    Ok(())
}

/// Which severities get through is the project's choice. Until it makes one, or once those of a
/// kind that it chose are gone, it is the most severe of that kind.
#[tokio::test]
async fn the_severities_that_a_project_chose_always_get_through() -> TestResult {
    use Severity::{Critical, Low};
    let (w, _) = ou_testkit::or_skip!(world().await?);
    let low = json!([Kind::Incident.severity(Low), Kind::Alert.severity(Low)]);
    let one_is_gone = json!([Uuid::new_v4(), Kind::Alert.severity(Low)]);
    let of_alerts = json!([Kind::Alert.severity(Low)]);
    let (critical_only, low_only, none) = (["Sent", "Held"], ["Held", "Sent"], ["Held", "Held"]);
    for (person, chosen, incidents_go, alerts_go) in [
        (ADA, Value::Null, critical_only, critical_only),
        (BOB, low, low_only, low_only),
        (CAT, json!([]), none, none),
        (DAN, one_is_gone, critical_only, low_only),
        (FAY, of_alerts, none, low_only),
    ] {
        sqlx::query(r#"UPDATE "Project" SET "onCallLimitExemptSeverityIds" = NULLIF($1, 'null')"#)
            .bind(&chosen)
            .execute(&w.pool)
            .await?;
        reach(&w, person, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
        let policy = w.policy("Payments", &[(&[person], 60)]).await?;
        // These use the limit up, also where they get through.
        storm(&w, policy, 2).await?;
        for (kind, goes) in [(Kind::Incident, incidents_go), (Kind::Alert, alerts_go)] {
            for (severity, status) in [Critical, Low].into_iter().zip(goes) {
                let record = open(&w, (kind, severity), policy).await?;
                let messages = messages(&w, kind, record).await?;
                assert_eq!(messages.len(), 1);
                assert_eq!(messages[0].0, status, "{chosen}: {kind:?}, {severity:?}");
            }
        }
    }
    Ok(())
}

/// A record that is raised to a severity which always gets through does not wait for the summary:
/// its page goes out within the minute. The rest waits on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_record_that_becomes_severe_goes_out_at_once() -> TestResult {
    for kind in [Kind::Incident, Kind::Alert] {
        let (w, twilio) = ou_testkit::or_skip!(world().await?);
        reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
        let policy = w.policy("Payments", &[(&[BOB], 60)]).await?;
        let mut records = Vec::new();
        for _ in 0..5 {
            records.push(open(&w, (kind, Severity::Low), policy).await?);
        }
        let raised = json!({ kind.severity_column(): kind.severity(Severity::Critical) });
        w.change(kind.table(), records[3], raised).await?;
        w.settle().await;
        // What comes until the job runs waits for the others' summary.
        records.push(open(&w, (kind, Severity::Low), policy).await?);
        w.person_page_job(0).await?;
        let texts = twilio.sent_to(BOBS_PHONE);
        assert_eq!(texts.len(), 3, "{texts:?}");
        let raised = match kind {
            Kind::Alert => "Critical alert #4",
            _ => "Critical incident #4",
        };
        assert!(texts[2].contains(raised), "{texts:?}");
        assert_went_out_itself(&w, kind, records[3]).await?;

        after(&w, 5).await?;
        let texts = twilio.sent_to(BOBS_PHONE);
        assert_eq!(texts.len(), 4, "{texts:?}");
        assert!(texts[3].contains(": 3 more "), "{texts:?}");
        assert_eq!(left_over(&w).await?, 0);
    }
    Ok(())
}

/// Whoever pages somebody by hand means to reach them now. OneUptime's own pages about the same
/// incident wait.
#[tokio::test]
async fn a_page_that_somebody_sends_by_hand_goes_out() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    let policy = w.policy("Payments", &[(&[BOB], 60)]).await?;
    storm(&w, policy, 3).await?;
    assert_eq!(twilio.sent_to(BOBS_PHONE).len(), 2);
    let incident = w.open(Kind::Incident, Severity::Low, &[]).await?;
    w.start_policy(Kind::Incident, incident, policy, &signed_in(ADA))
        .await?;
    on_their_way::finish().await;
    assert_eq!(statuses(&w, &[incident]).await?, ["Sent"]);
    assert_eq!(twilio.sent_to(BOBS_PHONE).len(), 3);
    Ok(())
}

/// The policy goes on as ever: a level whose message is held waits as long as it was set to, and
/// then the next one is paged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_level_whose_message_is_held_escalates_when_it_would_have() -> TestResult {
    let (w, _) = ou_testkit::or_skip!(world().await?);
    reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    email_no_more(&w, BOB).await?;
    let policy = w.policy("Payments", &[(&[BOB], 5), (&[CAT], 5)]).await?;
    let incident = storm(&w, policy, 3).await?[2];
    assert_eq!(people_paged(&w, incident).await?, ["Bob"]);
    w.run_job(4).await?;
    assert_eq!(people_paged(&w, incident).await?, ["Bob"]);
    w.run_job(6).await?;
    assert_eq!(people_paged(&w, incident).await?, ["Bob", "Cat"]);
    Ok(())
}

/// One message tells of all that was held, also of what somebody took meanwhile. Once people saw
/// to all of it nobody is woken for it, and the log says why.
#[tokio::test]
async fn nobody_is_woken_once_people_saw_to_all_that_was_held() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    let policy = w.policy("Payments", &[(&[BOB], 60)]).await?;
    let move_to = async |incident: Uuid, state: State| {
        w.move_to(Kind::Incident, incident, state, &signed_in(CAT))
            .await
    };
    let incidents = storm(&w, policy, 5).await?;
    move_to(incidents[3], State::Acknowledged).await?;
    after(&w, 5).await?;
    let texts = twilio.sent_to(BOBS_PHONE);
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert!(
        texts[2].contains(": 3 more incidents in the last"),
        "{texts:?}"
    );
    assert_eq!(statuses(&w, &incidents[2..]).await?, ["Sent in Summary"; 3]);

    pass(&w, 5).await?;
    let incidents = storm(&w, policy, 5).await?;
    let sent = twilio.sent_to(BOBS_PHONE).len();
    assert_eq!(sent, 5);
    move_to(incidents[2], State::Acknowledged).await?;
    move_to(incidents[3], State::Resolved).await?;
    w.delete("Incident", incidents[4]).await?;
    after(&w, 5).await?;
    assert_eq!(twilio.sent_to(BOBS_PHONE).len(), sent);
    let not_needed = format!(
        "{SMS_HELD}Nobody needed it any more once its summary was due, so it was not sent."
    );
    for incident in &incidents[2..4] {
        assert_eq!(
            messages(&w, Kind::Incident, *incident).await?,
            [("Skipped".to_string(), not_needed.clone())]
        );
    }
    assert_eq!(left_over(&w).await?, 0);
    Ok(())
}

/// Nobody saw to an incident that resolved by itself, so its person hears of it as they would have
/// at once.
#[tokio::test]
async fn an_incident_that_resolved_by_itself_is_told_of() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    let policy = w.policy("Payments", &[(&[BOB], 60)]).await?;
    let incidents = storm(&w, policy, 3).await?;
    let monitor = InteractionProps::root();
    w.move_to(Kind::Incident, incidents[2], State::Resolved, &monitor)
        .await?;
    after(&w, 5).await?;
    let texts = twilio.sent_to(BOBS_PHONE);
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert_sums_up(&texts[2], "1 more incident");
    assert_eq!(statuses(&w, &incidents[2..]).await?, ["Sent in Summary"]);
    Ok(())
}

/// An acknowledgement was a mistake. What nobody needed any more because of it goes out once it is
/// taken back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_an_acknowledgement_ended_goes_out_once_it_is_taken_back() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    let policy = w.policy("Payments", &[(&[BOB], 60)]).await?;
    let incident = storm(&w, policy, 3).await?[2];
    let (kind, acknowledged) = (Kind::Incident, State::Acknowledged);
    w.move_to(kind, incident, acknowledged, &signed_in(CAT))
        .await?;
    after(&w, 5).await?;
    assert_eq!(statuses(&w, &[incident]).await?, ["Skipped"]);

    take_back(&w, kind, incident, acknowledged).await?;
    let held = ("Held".to_string(), format!("{SMS_HELD}{WAITS}"));
    assert_eq!(messages(&w, kind, incident).await?, [held]);
    assert_eq!(logged(&w, incident).await?[0].0, "Held");
    assert_eq!(twilio.sent_to(BOBS_PHONE).len(), 2);
    w.person_page_job(0).await?;
    assert_eq!(twilio.sent_to(BOBS_PHONE).len(), 3);
    assert_went_out_itself(&w, kind, incident).await?;
    assert_eq!(left_over(&w).await?, 0);
    Ok(())
}

/// A policy is deleted while its message to Bob is held. The one that had left Bob to it sends the
/// text, and no second email.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_was_held_for_a_deleted_policy_is_sent_by_the_next() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    let before = w.policy("Checkout", &[(&[BOB], 60)]).await?;
    storm(&w, before, 2).await?;
    let first = w.policy("First", &[(&[BOB], 60)]).await?;
    let second = w.policy("Second", &[(&[BOB], 60)]).await?;
    let incident = open(&w, (Kind::Incident, Severity::Low), first).await?;
    let by_itself = InteractionProps::root();
    w.start_policy(Kind::Incident, incident, second, &by_itself)
        .await?;
    w.levels_paged().await?;
    w.settle().await;
    assert_eq!(statuses(&w, &[incident]).await?, ["Held"]);
    let emails = w.mail.read_by("bob").len();

    w.delete("OnCallDutyPolicy", first).await?;
    assert!(messages(&w, Kind::Incident, incident).await?.is_empty());
    w.person_page_job(1).await?;
    assert_eq!(statuses(&w, &[incident]).await?, ["Held"]);
    after(&w, 5).await?;
    assert_eq!(twilio.sent_to(BOBS_PHONE).len(), 3);
    assert_went_out_itself(&w, Kind::Incident, incident).await?;
    assert_eq!(w.mail.read_by("bob").len(), emails);
    Ok(())
}

/// None of Bob's rules sends the page, so it goes to the only thing Bob has verified, a phone. What
/// is held of it says so everywhere too, and goes out like any other.
#[tokio::test]
async fn a_page_that_no_rule_sends_is_held_like_any_other() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    has_number(&w, BOB, LimitedChannel::Sms, BOBS_PHONE).await?;
    let no_rules = format!(
        r#"DELETE FROM "UserNotificationRule" WHERE "userId" = '{BOB}';
           DELETE FROM "UserEmail" WHERE "userId" = '{BOB}'"#
    );
    run_sql(&w.pool, no_rules).await?;
    let policy = w.policy("Payments", &[(&[BOB], 60)]).await?;
    let incidents = storm(&w, policy, 4).await?;
    let held = format!("{SMS_HELD}{WAITS}");
    for incident in &incidents[2..] {
        assert_said_everywhere(&w, *incident, ("Held", &held)).await?;
    }
    after(&w, 5).await?;
    assert_eq!(twilio.sent_to(BOBS_PHONE).len(), 3);
    let told = format!("{SMS_HELD}It went out at <then>, in one summary of 2 pages.");
    for incident in &incidents[2..] {
        assert_said_everywhere(&w, *incident, ("Sent in Summary", &told)).await?;
    }
    Ok(())
}

/// How many summaries have not ended.
async fn left_over(w: &OnCallWorld) -> TestResult<i64> {
    let open = r#"SELECT count(*) FROM "ou_page_summaries" WHERE "ended_at" IS NULL"#;
    Ok(sqlx::query_scalar(open).fetch_one(&w.pool).await?)
}

/// A page that comes when the five minutes are over and the summary has yet to go out is told of
/// with it. One that comes while it is on its way does not wait for it, and is not forgotten
/// either.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_comes_as_the_summary_goes_out_is_not_forgotten() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    let policy = w.policy("Payments", &[(&[BOB], 60)]).await?;
    let mut incidents = storm(&w, policy, 4).await?;
    pass(&w, 5).await?;
    incidents.extend(storm(&w, policy, 1).await?);
    assert_eq!(statuses(&w, &incidents[4..]).await?, ["Held"]);

    let silence = Arc::clone(&twilio.silence).write_owned().await;
    w.start_person_page_job(0).await?;
    wait_until(|| twilio.sent_to(BOBS_PHONE).len() == 3).await?;
    let on_its_way = twilio.sent_to(BOBS_PHONE);
    assert!(
        on_its_way[2].contains(": 3 more incidents in the last"),
        "{on_its_way:?}"
    );
    for _ in 0..3 {
        incidents.push(w.open(Kind::Incident, Severity::Low, &[policy]).await?);
    }
    w.wait_for_people(Kind::Incident, incidents[7], 1).await?;
    drop(silence);
    on_their_way::finish().await;
    // The minutes before are over. With the summary, one more is as many as Bob may get.
    assert_eq!(
        statuses(&w, &incidents[2..]).await?,
        [["Sent in Summary"; 3], ["Sent", "Held", "Held"]].concat()
    );
    after(&w, 5).await?;
    assert_eq!(twilio.sent_to(BOBS_PHONE).len(), 5);
    assert_eq!(left_over(&w).await?, 0);
    Ok(())
}

async fn wait_until(is_so: impl Fn() -> bool) -> TestResult {
    let looking = async {
        while !is_so() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    Ok(tokio::time::timeout(Duration::from_secs(60), looking).await?)
}

/// Waits until a message about the incident stands like this.
async fn wait_until_it_is(w: &OnCallWorld, incident: Uuid, status: &str) -> TestResult {
    let looking = async {
        loop {
            let messages = messages(w, Kind::Incident, incident).await?;
            if messages.iter().any(|(now, _)| now == status) {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(60), looking).await?
}

/// The summary goes out while the last page that it tells of is still being written. Once that is,
/// it says what became of its message, and not that it waits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_that_is_told_of_as_it_is_written_says_so() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    let policy = w.policy("Payments", &[(&[BOB], 60)]).await?;
    storm(&w, policy, 3).await?;
    pass(&w, 5).await?;
    // No page says that it waits for a summary before the test lets it.
    let waits = r#"
        CREATE FUNCTION wait_for_the_test() RETURNS trigger LANGUAGE plpgsql AS $$
            BEGIN PERFORM pg_advisory_xact_lock(14381); RETURN NEW; END $$;
        CREATE TRIGGER wait_for_the_test BEFORE UPDATE ON "UserOnCallLog" FOR EACH ROW
            WHEN (NEW."statusMessage" LIKE '%It goes out in one summary%')
            EXECUTE FUNCTION wait_for_the_test();"#;
    run_sql(&w.pool, waits.to_string()).await?;
    let mut test = w.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(14381)")
        .execute(&mut *test)
        .await?;
    let incident = w.open(Kind::Incident, Severity::Low, &[policy]).await?;
    wait_until_it_is(&w, incident, "Held").await?;
    let meanwhile = async {
        wait_until_it_is(&w, incident, "Sent in Summary").await?;
        test.rollback().await?;
        TestResult::Ok(())
    };
    let (job, told) = tokio::join!(w.start_person_page_job(0), meanwhile);
    told?;
    job?;
    on_their_way::finish().await;
    assert_eq!(twilio.sent_to(BOBS_PHONE).len(), 3);
    let told = format!("{SMS_HELD}It went out at <then>, in one summary of 2 pages.");
    assert_said_everywhere(&w, incident, ("Sent in Summary", &told)).await
}

/// A server is killed while it sends a summary: another one sends it two minutes later. That it
/// comes twice is better than that it never does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_summary_outlives_the_server_that_was_sending_it() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    let w = Arc::new(w);
    reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    let policy = w.policy("Payments", &[(&[BOB], 60)]).await?;
    let incidents = storm(&w, policy, 4).await?;
    pass(&w, 5).await?;

    let silence = Arc::clone(&twilio.silence).write_owned().await;
    let server = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    let job = {
        let w = Arc::clone(&w);
        async move { w.start_person_page_job(0).await }
    };
    server.spawn(job).await??;
    wait_until(|| twilio.sent_to(BOBS_PHONE).len() == 3).await?;
    // Until it is gone, a connection that it opened still answers, and then breaks.
    let is_gone = move || server.shutdown_timeout(Duration::from_secs(20));
    tokio::task::spawn_blocking(is_gone).await?;
    on_their_way::finish().await;
    drop(silence);
    assert_eq!(statuses(&w, &incidents[2..]).await?, ["Held"; 2]);

    // For all that anybody knows, that server is still at it.
    after(&w, 1).await?;
    assert_eq!(twilio.sent_to(BOBS_PHONE).len(), 3);
    after(&w, 1).await?;
    let texts = twilio.sent_to(BOBS_PHONE);
    assert_eq!(texts.len(), 4, "{texts:?}");
    assert!(
        texts[3].contains(": 2 more incidents in the last"),
        "{texts:?}"
    );
    assert_eq!(statuses(&w, &incidents[2..]).await?, ["Sent in Summary"; 2]);
    after(&w, 5).await?;
    assert_eq!(twilio.sent_to(BOBS_PHONE).len(), 4);
    Ok(())
}

/// The number is gone that the pages were held for: the summary goes to the one that the person
/// has now, and by email where they have none.
#[tokio::test]
async fn a_summary_finds_a_person_whose_number_is_another_or_none() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    let number = reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    let policy = w.policy("Payments", &[(&[BOB], 60)]).await?;
    let incidents = storm(&w, policy, 4).await?;
    w.delete("UserSMS", number).await?;
    let number = has_number(&w, BOB, LimitedChannel::Sms, BOBS_NEW_PHONE).await?;
    after(&w, 5).await?;
    assert_eq!(twilio.sent_to(BOBS_PHONE).len(), 2);
    let texts = twilio.sent_to(BOBS_NEW_PHONE);
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert_sums_up(&texts[0], "2 more incidents");
    assert_eq!(statuses(&w, &incidents[2..]).await?, ["Sent in Summary"; 2]);

    w.delete("UserSMS", number).await?;
    after(&w, 5).await?;
    reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    let incidents = storm(&w, policy, 4).await?;
    let unverified = r#"UPDATE "UserSMS" SET "isVerified" = false"#;
    run_sql(&w.pool, unverified.to_string()).await?;
    w.mail.empty();
    after(&w, 5).await?;
    let subject = "Pages from Acme that could not reach your phone".to_string();
    assert_eq!(w.mail.sent(), [("bob".to_string(), subject)]);
    let email = w.mail.read_by("bob").concat();
    assert!(email.contains("2 more incidents in the last "), "{email}");
    let by_email = format!("{SMS_HELD}It went out by email at <then>, in one summary of 2 pages, as OneUptime had no phone number left to reach this person on.");
    for incident in &incidents[2..] {
        assert_said_everywhere(&w, *incident, ("Sent in Summary", &by_email)).await?;
    }
    Ok(())
}

/// A storm keeps the job busy for minutes. A summary that comes due meanwhile does not wait until
/// it is through.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_summary_that_comes_due_while_the_job_is_busy_goes_out() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    reach(&w, CAT, LimitedChannel::Sms, CATS_PHONE, 0).await?;
    let of_cat = w.policy("Checkout", &[(&[CAT], 60)]).await?;
    storm(&w, of_cat, 4).await?;
    pass(&w, 5).await?;
    let of_bob = w.policy("Payments", &[(&[BOB], 60)]).await?;
    storm(&w, of_bob, 4).await?;
    // The job has a page of Dan's to go on with, whose rules it cannot read yet.
    w.notify(DAN, 5).await?;
    let of_dan = w.policy("Database", &[(&[DAN], 60)]).await?;
    storm(&w, of_dan, 1).await?;
    let mut rules = w.pool.begin().await?;
    sqlx::query(r#"LOCK TABLE "UserNotificationRule" IN ACCESS EXCLUSIVE MODE"#)
        .execute(&mut *rules)
        .await?;

    let meanwhile = async {
        // Cat's was due as the job began. Bob's is not until now.
        wait_until(|| twilio.sent_to(CATS_PHONE).len() == 3).await?;
        assert_eq!(twilio.sent_to(BOBS_PHONE).len(), 2);
        pass(&w, 5).await?;
        wait_until(|| twilio.sent_to(BOBS_PHONE).len() == 3).await?;
        rules.rollback().await?;
        TestResult::Ok(())
    };
    let (job, told) = tokio::join!(w.start_person_page_job(0), meanwhile);
    told?;
    job?;
    on_their_way::finish().await;
    assert_eq!(left_over(&w).await?, 0);
    Ok(())
}

/// Nobody can tell what became of the incidents: the summary goes out, as it would for some that
/// are still open.
#[tokio::test]
async fn a_summary_goes_out_when_what_became_of_its_pages_cannot_be_read() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    let policy = w.policy("Payments", &[(&[BOB], 60)]).await?;
    let incidents = storm(&w, policy, 4).await?;
    for incident in &incidents[2..] {
        let acknowledged = State::Acknowledged;
        w.move_to(Kind::Incident, *incident, acknowledged, &signed_in(CAT))
            .await?;
    }
    let breaks = r#"ALTER TABLE "IncidentState" RENAME TO "away""#;
    run_sql(&w.pool, breaks.to_string()).await?;
    pass(&w, 5).await?;
    try_the_job(&w, 0).await;
    let texts = twilio.sent_to(BOBS_PHONE);
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert_sums_up(&texts[2], "2 more incidents");
    assert_eq!(statuses(&w, &incidents[2..]).await?, ["Sent in Summary"; 2]);
    Ok(())
}

/// A person who left the project gets no summary of it, as they get no page.
#[tokio::test]
async fn whoever_left_the_project_gets_no_summary() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    let policy = w.policy("Payments", &[(&[BOB], 60)]).await?;
    let incidents = storm(&w, policy, 4).await?;
    w.leave_project(BOB).await?;
    after(&w, 5).await?;
    assert_eq!(twilio.sent_to(BOBS_PHONE).len(), 2);
    assert_eq!(statuses(&w, &incidents[2..]).await?, ["Skipped"; 2]);
    Ok(())
}

/// Twilio refuses the summary: each page says why it did not arrive, and its level, which reached
/// nobody, goes on to the next at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_summary_that_is_refused_is_a_page_that_was_not_delivered() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    email_no_more(&w, BOB).await?;
    let policy = w.policy("Payments", &[(&[BOB], 60), (&[CAT], 60)]).await?;
    let incidents = storm(&w, policy, 4).await?;
    *twilio.answer.lock() = Answer::Refuses;
    after(&w, 5).await?;
    w.settle().await;
    for incident in &incidents[2..] {
        let messages = messages(&w, Kind::Incident, *incident).await?;
        let (status, line) = &messages[0];
        assert_eq!((messages.len(), status.as_str()), (1, "Error"), "{line}");
        assert!(
            line.starts_with(&format!("{SMS_HELD}Its summary was not delivered. ")),
            "{line}"
        );
        assert_eq!(people_paged(&w, *incident).await?, ["Bob", "Cat"]);
    }
    assert_eq!(left_over(&w).await?, 0);
    Ok(())
}

/// What the summary needs cannot be read for a while: everything stays held, says why, and goes out
/// once it can, however long that takes within a day. What is held meanwhile goes with it.
#[tokio::test]
async fn a_summary_that_cannot_go_out_yet_is_tried_again() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    let policy = w.policy("Payments", &[(&[BOB], 60)]).await?;
    let mut incidents = storm(&w, policy, 4).await?;
    provider_is_known(&w, false).await?;
    let not_sent_yet = format!(
        "{SMS_HELD}Its summary was not sent yet. OneUptime tries again soon after <then>. Last try: {UNKNOWN_PROVIDER}"
    );
    for minutes in [5, 60, 120] {
        after(&w, minutes).await?;
        assert_eq!(twilio.sent_to(BOBS_PHONE).len(), 2);
        for incident in &incidents[2..] {
            assert_said_everywhere(&w, *incident, ("Held", &not_sent_yet)).await?;
        }
    }
    incidents.extend(storm(&w, policy, 1).await?);
    assert_eq!(statuses(&w, &incidents[4..]).await?, ["Held"]);
    provider_is_known(&w, true).await?;
    after(&w, 5).await?;
    let texts = twilio.sent_to(BOBS_PHONE);
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert!(
        texts[2].contains(": 3 more incidents in the last 3 hours"),
        "{texts:?}"
    );
    assert_eq!(statuses(&w, &incidents[2..]).await?, ["Sent in Summary"; 3]);
    Ok(())
}

/// Nobody waits for a person whose summary does not go out: the next level is paged at once. The
/// summary still goes out when it can.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_level_whose_summary_does_not_go_out_is_passed_at_once() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    email_no_more(&w, BOB).await?;
    let policy = w.policy("Payments", &[(&[BOB], 60), (&[CAT], 60)]).await?;
    let incidents = storm(&w, policy, 4).await?;
    provider_is_known(&w, false).await?;
    after(&w, 5).await?;
    w.settle().await;
    for incident in &incidents[2..] {
        assert_eq!(people_paged(&w, *incident).await?, ["Bob", "Cat"]);
    }
    for incident in &incidents[..2] {
        assert_eq!(people_paged(&w, *incident).await?, ["Bob"]);
    }
    provider_is_known(&w, true).await?;
    after(&w, 5).await?;
    assert_eq!(twilio.sent_to(BOBS_PHONE).len(), 3);
    Ok(())
}

/// Messages that cannot go out yet take up the limit for as long as they wait, as all of them go
/// out together: those and one summary are what a person gets then.
#[tokio::test]
async fn messages_that_have_yet_to_go_out_count_until_they_do() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    let policy = w.policy("Payments", &[(&[BOB], 60)]).await?;
    provider_is_known(&w, false).await?;
    let mut incidents = storm(&w, policy, 2).await?;
    after(&w, 6).await?;
    incidents.extend(storm(&w, policy, 3).await?);
    assert_eq!(
        statuses(&w, &incidents).await?,
        ["Sending", "Sending", "Held", "Held", "Held"]
    );
    provider_is_known(&w, true).await?;
    after(&w, 10).await?;
    assert_eq!(twilio.sent_to(BOBS_PHONE).len(), 3);
    assert_eq!(
        statuses(&w, &incidents).await?,
        [["Sent"; 2].as_slice(), &["Sent in Summary"; 3]].concat()
    );
    Ok(())
}

/// Whatever keeps the messages from being counted lets the page through: settings that cannot be
/// read, a count that fails, another page that never ends counting.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_limit_that_cannot_be_told_holds_nothing() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    let policy = w.policy("Payments", &[(&[BOB], 60)]).await?;
    storm(&w, policy, 2).await?;
    let failures = [
        (
            r#"ALTER TABLE "Project" RENAME COLUMN "onCallSmsLimit" TO "away""#,
            r#"ALTER TABLE "Project" RENAME COLUMN "away" TO "onCallSmsLimit""#,
        ),
        (
            r#"ALTER TABLE "ou_page_summaries" RENAME TO "away""#,
            r#"ALTER TABLE "away" RENAME TO "ou_page_summaries""#,
        ),
        (
            r#"ALTER TABLE "ou_held_notifications" RENAME TO "away""#,
            r#"ALTER TABLE "away" RENAME TO "ou_held_notifications""#,
        ),
    ];
    for (sent, (breaks, mends)) in (3..).zip(failures) {
        run_sql(&w.pool, breaks.to_string()).await?;
        let incident = storm(&w, policy, 1).await?;
        run_sql(&w.pool, mends.to_string()).await?;
        assert_eq!(statuses(&w, &incident).await?, ["Sent"], "{breaks}");
        assert_eq!(twilio.sent_to(BOBS_PHONE).len(), sent, "{breaks}");
    }

    let mut other: PgConnection = PgConnection::connect_with(&w.pool.connect_options()).await?;
    let mut counts = other.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("on-call-limit:{PROJECT}:{BOB}:SMS"))
        .execute(&mut *counts)
        .await?;
    let incident = storm(&w, policy, 1).await?;
    assert_eq!(statuses(&w, &incident).await?, ["Sent"]);
    counts.rollback().await?;
    // Nothing of all that stays: the next one is held.
    let incident = storm(&w, policy, 1).await?;
    assert_eq!(statuses(&w, &incident).await?, ["Held"]);
    Ok(())
}

/// The job that sends summaries has not run for minutes: nothing more is held for nobody to
/// send. What was held goes out once it runs again.
#[tokio::test]
async fn nothing_is_held_while_nobody_sends_the_summaries() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    reach(&w, CAT, LimitedChannel::Sms, CATS_PHONE, 0).await?;
    let policy = w.policy("Payments", &[(&[BOB], 60)]).await?;
    let held = storm(&w, policy, 4).await?;
    pass(&w, 9).await?;
    let of_cat = w.policy("Checkout", &[(&[CAT], 60)]).await?;
    let mut later = storm(&w, policy, 3).await?;
    later.extend(storm(&w, of_cat, 3).await?);
    assert_eq!(statuses(&w, &later).await?, ["Sent"; 6]);
    assert_eq!(twilio.sent_to(BOBS_PHONE).len(), 5);
    assert_eq!(twilio.sent_to(CATS_PHONE).len(), 3);

    w.person_page_job(0).await?;
    assert_eq!(statuses(&w, &held[2..]).await?, ["Sent in Summary"; 2]);
    let next = storm(&w, policy, 1).await?;
    assert_eq!(statuses(&w, &next).await?, ["Held"]);
    Ok(())
}

/// A summary that no server brings to its end, however often one begins it, keeps nothing more of
/// its person back. The limits of others hold as ever, and once it can go out it does.
#[tokio::test]
async fn nothing_more_is_held_for_a_person_whose_summary_never_goes_out() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    reach(&w, CAT, LimitedChannel::Sms, CATS_PHONE, 0).await?;
    let policy = w.policy("Payments", &[(&[BOB], 60)]).await?;
    let held = storm(&w, policy, 4).await?;
    // Only who sends a summary writes this.
    let breaks = r#"ALTER TABLE "ou_held_notifications" RENAME COLUMN "sent_with" TO "away""#;
    run_sql(&w.pool, breaks.to_string()).await?;
    for minutes in [5, 2, 2] {
        after(&w, minutes).await?;
    }
    let of_cat = w.policy("Checkout", &[(&[CAT], 60)]).await?;
    let of_bob = storm(&w, policy, 4).await?;
    assert_eq!(statuses(&w, &of_bob).await?, ["Sent"; 4]);
    let of_cat = storm(&w, of_cat, 3).await?;
    assert_eq!(statuses(&w, &of_cat).await?, ["Sent", "Sent", "Held"]);
    assert_eq!(statuses(&w, &held[2..]).await?, ["Held"; 2]);

    let mends = r#"ALTER TABLE "ou_held_notifications" RENAME COLUMN "away" TO "sent_with""#;
    run_sql(&w.pool, mends.to_string()).await?;
    after(&w, 2).await?;
    let texts = twilio.sent_to(BOBS_PHONE);
    assert_eq!(texts.len(), 7, "{texts:?}");
    let is_after =
        |minutes| texts[6].contains(&format!(": 2 more incidents in the last {minutes} minutes"));
    assert!(is_after(11) || is_after(12), "{texts:?}");
    assert_eq!(statuses(&w, &held[2..]).await?, ["Sent in Summary"; 2]);
    let next = storm(&w, policy, 1).await?;
    assert_eq!(statuses(&w, &next).await?, ["Held"]);
    Ok(())
}

/// Valkey is away the whole time. The database alone counts, so the limit holds as ever and the
/// summary goes out.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_limit_holds_while_valkey_is_away() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 5).await?;
    let policy = w.policy("Payments", &[(&[BOB], 60)]).await?;
    let incidents = storm(&w, policy, 4).await?;
    let live = LiveNotificationDispatcher::clone(&w.live).with_cache(Arc::new(ValkeyAway));
    let run_the_job = async |minutes: i64| -> TestResult {
        execute_pending_user_on_call_logs(
            UserOnCallPendingDeps {
                pool: &w.pool,
                service: &w.service,
                cache: &ValkeyAway,
                dispatcher: &live,
            },
            Utc::now() + chrono::Duration::minutes(minutes),
            &|| false,
        )
        .await?;
        on_their_way::finish().await;
        Ok(())
    };
    run_the_job(6).await?;
    let mut statuses_now = statuses(&w, &incidents).await?;
    statuses_now.sort();
    assert_eq!(statuses_now, ["Held", "Held", "Sent", "Sent"]);
    pass(&w, 5).await?;
    run_the_job(6).await?;
    let texts = twilio.sent_to(BOBS_PHONE);
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert!(
        texts[2].contains(": 2 more incidents in the last"),
        "{texts:?}"
    );
    Ok(())
}

/// A test page is no alert: it goes out in the middle of a storm, and no alert waits for it.
#[tokio::test]
async fn a_test_page_is_neither_held_nor_counted() -> TestResult {
    let (w, twilio) = ou_testkit::or_skip!(world().await?);
    reach(&w, ADA, LimitedChannel::Sms, BOBS_PHONE, 0).await?;
    let policy = w.policy("Payments", &[(&[ADA], 60)]).await?;
    let before = storm(&w, policy, 1).await?;
    crate::sent_again_pg::send_ada_a_test_page(&w).await?;
    w.settle().await;
    let after = storm(&w, policy, 2).await?;
    assert_eq!(statuses(&w, &before).await?, ["Sent"]);
    assert_eq!(statuses(&w, &after).await?, ["Sent", "Held"]);
    let texts = twilio.sent_to(BOBS_PHONE);
    assert_eq!(texts.len(), 3, "{texts:?}");
    Ok(())
}

/// How many worlds, each with a database of its own, share the answers of a test.
const WORLDS: usize = 8;

/// The tables that a page and its messages are written in, each after those it points to.
const PAGES: [&str; 7] = [
    "OnCallDutyPolicyExecutionLog",
    "OnCallDutyPolicyExecutionLogTimeline",
    "UserOnCallLog",
    "UserOnCallLogTimeline",
    "SmsLog",
    "ou_page_summaries",
    "ou_held_notifications",
];

/// Which of the job's runs loses an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Loses {
    /// The one that holds the messages.
    TheOneThatHolds,
    /// The one that sends the summary.
    TheOneThatTells,
}

/// Two incidents that text Bob, who just got as many messages as Bob may, in a world that asks its
/// database through a relay. The run that is to lose an answer comes next.
struct Storm {
    w: OnCallWorld,
    twilio: Twilio,
    relay: SilentRelay,
    incidents: Vec<Uuid>,
}

impl Storm {
    async fn before(loses: Loses) -> TestResult<Option<Self>> {
        let Some(db) = ou_db_pg::testing::fresh_database().await? else {
            return Ok(None);
        };
        let mails = PgPoolOptions::new()
            .max_connections(2)
            .connect(db.url())
            .await?;
        let relay = SilentRelay::start(db.url()).await?;
        let pool = PgPoolOptions::new()
            .max_connections(10)
            .connect(relay.url())
            .await?;
        let mut w = OnCallWorld::on(db, pool.clone(), pool, mails).await?;
        let twilio = Twilio::default();
        let live = LiveNotificationDispatcher::clone(&w.live);
        w.live = Arc::new(live.with_twilio_base_url(twilio.listen().await?));
        limit(&w).await?;
        let sms = LimitedChannel::Sms.name();
        let got_one = format!(
            r#"UPDATE "Project" SET "onCallSmsLimit" = 1, "onCallLimitMinutes" = 30;
               INSERT INTO "ou_page_summaries" ("id", "project_id", "user_id", "channel",
                                                "takes_more", "due_at", "begun_at", "sent_at", "ended_at")
               VALUES (gen_random_uuid(), '{PROJECT}', '{BOB}', '{sms}',
                       false, now(), now(), now(), now());"#
        );
        run_sql(&w.pool, got_one).await?;
        reach(&w, BOB, LimitedChannel::Sms, BOBS_PHONE, 5).await?;
        let policy = w.policy("Payments", &[(&[BOB], 600)]).await?;
        let incidents = storm(&w, policy, 2).await?;
        if loses == Loses::TheOneThatTells {
            w.person_page_job(6).await?;
            assert_eq!(statuses(&w, &incidents).await?, ["Held", "Held"]);
            pass(&w, 30).await?;
        }
        let keep = PAGES
            .map(|table| format!(r#"CREATE TABLE "{table} before" AS TABLE "{table}";"#))
            .concat();
        run_sql(&w.pool, keep).await?;
        Ok(Some(Self {
            w,
            twilio,
            relay,
            incidents,
        }))
    }

    /// Everything is again as it was before the first run that lost an answer.
    async fn again(&self) -> TestResult {
        let forget = PAGES
            .map(|table| format!(r#"DELETE FROM "{table}";"#))
            .concat();
        let back = PAGES
            .map(|table| format!(r#"INSERT INTO "{table}" TABLE "{table} before";"#))
            .concat();
        run_sql(&self.w.pool, forget + &back).await?;
        // A page whose try failed waits for the next one, as the cache has it.
        for key in self.w.cache.keys_starting_with("").await? {
            self.w.cache.delete(&key).await?;
        }
        self.twilio.asked.lock().clear();
        Ok(())
    }

    /// Loses the answer to the `message`th message of the next run. Whether that run asked as
    /// much, and what is wrong in the end.
    async fn without_the_answer(&self, message: u64) -> TestResult<(bool, Option<String>)> {
        let w = &self.w;
        self.again().await?;
        self.relay.lose_the_answer_after(message);
        let ended = try_the_job(w, 6).await;
        let was_lost = self.relay.stop_losing().await;
        // The next runs, some minutes later, set right what the lost answer left.
        try_the_job(w, 10).await;
        pass(w, 30).await?;
        try_the_job(w, 10).await;

        let mut untold = Vec::new();
        for incident in &self.incidents {
            let messages = messages(w, Kind::Incident, *incident).await?;
            let is_told = |(status, _): &(String, String)| {
                matches!(status.as_str(), "Sent" | "Sent in Summary")
            };
            if !messages.iter().any(is_told) {
                untold.push(messages);
            }
        }
        let texts = self.twilio.sent_to(BOBS_PHONE);
        // The summary, and once more when nobody knows whether it went out. Or one page itself,
        // when nobody could tell how many messages Bob had got, and then the other one.
        let is_as_it_should = untold.is_empty() && (1..=2).contains(&texts.len());
        let left_over = left_over(w).await?;
        let wrong = (!is_as_it_should || left_over != 0).then(|| {
            format!("Without the answer to message {message} the job ended with {ended}. Not told: {untold:?}. Summaries left: {left_over}. Sent: {texts:?}")
        });
        Ok((was_lost, wrong))
    }
}

/// Runs the job as if `minutes` had passed since the pages, whether it can or not.
async fn try_the_job(w: &OnCallWorld, minutes: i64) -> String {
    let ended = w.start_person_page_job(minutes).await;
    on_their_way::finish().await;
    format!("{ended:?}")
}

/// Loses the answer to every second message of a run, the `first` one first, until the run is
/// over before it. Two tests share the messages: a test is stopped after five minutes.
async fn nothing_is_forgotten(loses: Loses, first: u64) -> TestResult {
    let worlds = (first..).step_by(2).take(WORLDS).map(|first| async move {
        let mut tried = Vec::new();
        let Some(storm) = Storm::before(loses).await? else {
            return Ok((tried, None));
        };
        for message in (first..).step_by(2 * WORLDS) {
            let (was_lost, wrong) = storm.without_the_answer(message).await?;
            tried.push((was_lost, wrong));
            if !was_lost {
                break;
            }
        }
        // A world that is through waits for the others: its end deletes its database.
        TestResult::Ok((tried, Some(storm)))
    });
    let worlds = try_join_all(worlds).await?;
    let tried: Vec<_> = worlds.iter().flat_map(|(tried, _)| tried).collect();
    let wrong: Vec<&String> = tried
        .iter()
        .filter_map(|(_, wrong)| wrong.as_ref())
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
    let lost = tried.iter().filter(|(was_lost, _)| *was_lost).count();
    assert!(tried.is_empty() || lost > WORLDS, "{lost}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_is_forgotten_whichever_odd_answer_is_lost_as_it_is_held() -> TestResult {
    nothing_is_forgotten(Loses::TheOneThatHolds, 1).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_is_forgotten_whichever_even_answer_is_lost_as_it_is_held() -> TestResult {
    nothing_is_forgotten(Loses::TheOneThatHolds, 2).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_is_forgotten_whichever_odd_answer_is_lost_as_it_is_told() -> TestResult {
    nothing_is_forgotten(Loses::TheOneThatTells, 1).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_is_forgotten_whichever_even_answer_is_lost_as_it_is_told() -> TestResult {
    nothing_is_forgotten(Loses::TheOneThatTells, 2).await
}
