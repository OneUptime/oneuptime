//! The Outage Notifications card's tests (#14593; Node's `ServerAlertTest`
//! and the destinations' `sendTest`): a test through every way master
//! admins chose, as an outage notification goes - a push to their devices,
//! an SMS to the number given, an email to the Admin Notification Email,
//! and, where the master admins' own email carries what nothing else takes,
//! an email to the admin who pressed it alone - each answering whether it
//! took the test and, when it did not, what the provider or the server
//! said. Each way is tried whether or not the server thinks it works: a
//! test is how a master admin finds out. A push turned off for the whole
//! server is not tried, and says so.
//!
//! An alert destination's test is the event the destination would be sent,
//! resolved at once where it opens an incident.

use std::fmt;

use async_trait::async_trait;
use chrono::Utc;
use ou_auth::server_sending::ServerSendingState;
use ou_notifications::email_settings::is_valid_email;
use serde_json::{json, Value};

use crate::executors::finding_alerts::{
    read_alert_config, server_name, SendOutcome, ServerAlertChannel, ServerAlertSettings,
    ServerSenders, HEALTH_OVERVIEW_PATH,
};
use crate::executors::server_alert_destinations::{
    DestinationLinks, DestinationTestResult, ServerAlertDestination, ServerAlertDestinationSender,
};
use crate::executors::server_sending_states::{read_server_sending_states, PUSH_TURNED_OFF};
use crate::executors::support::ExecutorDeps;

/// What the SMS says when the number is none (`SERVER_ALERT_NOT_SENT_REASONS.notANumber`).
pub const NOT_A_NUMBER: &str = "The number to text is not a phone number.";

/// What the email says when the address is none (`SERVER_ALERT_NOT_SENT_REASONS.notAnEmail`).
pub const NOT_AN_EMAIL: &str = "The Admin Notification Email is not an email address.";

/// What the master admins' own email says when the admin who pressed it has
/// none (`SERVER_ALERT_NOT_SENT_REASONS.noOwnEmail`).
pub const NO_OWN_EMAIL: &str = "Your account has no email address.";

/// The longest number a phone column keeps (`ColumnLength.Phone`).
const PHONE_MAX_LENGTH: usize = 30;

/// How one way took the test (`ServerAlertTestResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerAlertTestResult {
    /// The way.
    pub channel: ServerAlertChannel,
    /// It took it.
    pub took: bool,
    /// Why not, in the provider's or the server's words; none when it took it.
    pub said: Option<String>,
}

impl ServerAlertTestResult {
    fn of(channel: ServerAlertChannel, outcome: SendOutcome) -> Self {
        Self {
            channel,
            took: outcome.took,
            said: outcome.said,
        }
    }

    /// As the Admin Dashboard reads it.
    pub fn to_json(&self) -> Value {
        json!({
            "channel": self.channel.name(),
            "took": self.took,
            "said": self.said,
        })
    }
}

/// The answer of `POST /global-config/server-alerts/test` (`ServerAlertTestAnswer`).
pub fn test_answer(results: &[ServerAlertTestResult]) -> Value {
    json!({
        "results": results.iter().map(ServerAlertTestResult::to_json).collect::<Vec<_>>(),
    })
}

/// The test's words: a title, and a sentence short enough for an SMS
/// (`getServerAlertTestText`).
pub fn server_alert_test_text(server: &str) -> (String, String) {
    (
        format!("Test outage notification from {server}"),
        format!(
            "A test from {server}: master admins are told this way when its email, probes or datastores stop working."
        ),
    )
}

/// The number as a phone number is kept (`new Phone`): as typed when it
/// reads as three, three and four or more digits; else its digits, when
/// they are a number; else none.
pub fn read_phone(value: &str) -> Option<String> {
    let typed = value.trim();
    if is_grouped_phone(typed) {
        return Some(typed.to_string());
    }
    if typed.chars().count() > PHONE_MAX_LENGTH {
        return None;
    }
    let digits: String = typed
        .chars()
        .filter(|c| !(c.is_whitespace() || matches!(c, '(' | ')' | '.' | '-')))
        .collect();
    let bare = digits.strip_prefix('+').unwrap_or(&digits);
    ((8..=15).contains(&bare.len()) && bare.bytes().all(|b| b.is_ascii_digit())).then_some(digits)
}

/// `^[+]?[(]?[0-9]{3}[)]?[-\s.]?[0-9]{3}[-\s.]?[0-9]{4,7}$`.
fn is_grouped_phone(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let mut at = 0;
    let skip = |at: &mut usize, accept: &dyn Fn(char) -> bool| {
        if chars.get(*at).copied().is_some_and(accept) {
            *at += 1;
        }
    };
    let digits = |at: &mut usize, count: usize| -> bool {
        let taken = chars[*at..]
            .iter()
            .take(count)
            .take_while(|c| c.is_ascii_digit())
            .count();
        *at += taken;
        taken == count
    };
    let is_separator = |c: char| c == '-' || c == '.' || c.is_whitespace();
    skip(&mut at, &|c| c == '+');
    skip(&mut at, &|c| c == '(');
    if !digits(&mut at, 3) {
        return false;
    }
    skip(&mut at, &|c| c == ')');
    skip(&mut at, &is_separator);
    if !digits(&mut at, 3) {
        return false;
    }
    skip(&mut at, &is_separator);
    let rest = &chars[at..];
    (4..=7).contains(&rest.len()) && rest.iter().all(char::is_ascii_digit)
}

/// The address as an email is kept (`new Email`): trimmed, in lower case,
/// when it is one.
fn read_email(value: &str) -> Option<String> {
    let email = value.trim().to_lowercase();
    is_valid_email(&email).then_some(email)
}

/// The Send Test (`ServerAlertTest.send`): through every way master admins
/// chose, in the order a message is tried; the master admins' own email on
/// `requester_email` alone.
pub async fn send_server_alert_test(
    deps: &ExecutorDeps,
    senders: &ServerSenders,
    requester_email: Option<&str>,
) -> Result<Vec<ServerAlertTestResult>, sqlx::Error> {
    let config = read_alert_config(&deps.pool).await?;
    let settings = ServerAlertSettings::of(
        config.sms_number,
        config.is_push_on,
        config.admin_notification_email,
        deps.billing_enabled,
        None,
    );
    let (title, body) = server_alert_test_text(&server_name(deps));
    let mut results = Vec::new();

    if settings.is_push_on {
        let push = read_server_sending_states(&deps.pool, &deps.env)
            .await?
            .push;
        let outcome = if push.state == ServerSendingState::NotSetUp {
            SendOutcome {
                took: false,
                said: Some(
                    push.set_up_problem
                        .unwrap_or_else(|| PUSH_TURNED_OFF.to_string()),
                ),
            }
        } else {
            let tag = "server-alert-test";
            let push = senders.send_push(&title, &body, HEALTH_OVERVIEW_PATH, tag);
            push.await
        };
        results.push(ServerAlertTestResult::of(ServerAlertChannel::Push, outcome));
    }

    if let Some(number) = settings.sms_number.as_deref() {
        let outcome = match read_phone(number) {
            Some(to) => senders.send_sms(&to, &body).await,
            None => SendOutcome::refused(NOT_A_NUMBER),
        };
        results.push(ServerAlertTestResult::of(ServerAlertChannel::Sms, outcome));
    }

    if let Some(email) = settings.admin_notification_email.as_deref() {
        let outcome = match read_email(email) {
            Some(to) => senders.send_email(&to, &title, &body).await,
            None => SendOutcome::refused(NOT_AN_EMAIL),
        };
        results.push(ServerAlertTestResult::of(
            ServerAlertChannel::Email,
            outcome,
        ));
    }

    if settings.is_master_admins_fallback_on {
        let outcome = match requester_email.and_then(read_email) {
            Some(to) => senders.send_email(&to, &title, &body).await,
            None => SendOutcome::refused(NO_OWN_EMAIL),
        };
        results.push(ServerAlertTestResult::of(
            ServerAlertChannel::MasterAdmins,
            outcome,
        ));
    }

    Ok(results)
}

/// The Outage Notifications card's tests, as the API server sends them,
/// and what the card reads.
#[async_trait]
pub trait ServerAlertTests: Send + Sync + fmt::Debug {
    /// Whom outage notifications reach now and what each subject last told
    /// (`{ reach, told }`, `server_alert_card::read_answer`). Where nothing
    /// reads the server, neither could be read: both `null`, never "nobody".
    async fn read_answer(&self) -> Value {
        json!({ "reach": Value::Null, "told": Value::Null })
    }

    /// The Send Test, on behalf of the master admin whose email is
    /// `requester_email`; or why it could not be sent.
    async fn send_test(
        &self,
        requester_email: Option<&str>,
    ) -> Result<Vec<ServerAlertTestResult>, String>;

    /// A test of one alert destination.
    async fn send_destination_test(
        &self,
        destination: &ServerAlertDestination,
    ) -> DestinationTestResult;
}

/// The tests through the server's own settings and senders.
#[derive(Debug, Clone)]
pub struct LiveServerAlertTests {
    deps: ExecutorDeps,
    senders: ServerSenders,
    destination_sender: ServerAlertDestinationSender,
}

impl LiveServerAlertTests {
    /// Through what `deps` reads and sends with.
    pub fn new(deps: ExecutorDeps) -> Self {
        let senders = ServerSenders::new(&deps);
        let destination_sender = ServerAlertDestinationSender::new(&deps);
        Self {
            deps,
            senders,
            destination_sender,
        }
    }
}

#[async_trait]
impl ServerAlertTests for LiveServerAlertTests {
    async fn read_answer(&self) -> Value {
        crate::executors::server_alert_card::read_answer(&self.deps).await
    }

    async fn send_test(
        &self,
        requester_email: Option<&str>,
    ) -> Result<Vec<ServerAlertTestResult>, String> {
        send_server_alert_test(&self.deps, &self.senders, requester_email)
            .await
            .map_err(|err| {
                tracing::warn!(error = %err, "Could not read the outage notifications' settings for a Send Test.");
                "Could not read the outage notifications' settings.".to_string()
            })
    }

    async fn send_destination_test(
        &self,
        destination: &ServerAlertDestination,
    ) -> DestinationTestResult {
        self.destination_sender
            .send_test(
                destination,
                &server_name(&self.deps),
                &DestinationLinks::of(&self.deps),
                Utc::now(),
            )
            .await
    }
}

/// What a server that sends no test says: it is not served here.
pub const SERVER_ALERT_TESTS_NOT_SERVED: &str =
    "This server does not send the outage notifications' tests.";

/// The tests where nothing sends them: each refused, saying so.
#[derive(Debug, Clone, Copy, Default)]
pub struct NotServedServerAlertTests;

#[async_trait]
impl ServerAlertTests for NotServedServerAlertTests {
    async fn send_test(
        &self,
        _requester_email: Option<&str>,
    ) -> Result<Vec<ServerAlertTestResult>, String> {
        Err(SERVER_ALERT_TESTS_NOT_SERVED.to_string())
    }

    async fn send_destination_test(
        &self,
        _destination: &ServerAlertDestination,
    ) -> DestinationTestResult {
        DestinationTestResult {
            took: false,
            said: Some(SERVER_ALERT_TESTS_NOT_SERVED.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executors::server_alert_destinations::{
        DestinationKind, DestinationRegion, ServerAlertDestination,
    };
    use crate::test_helpers::{capture_mail_service, test_deps};
    use uuid::Uuid;

    impl LiveServerAlertTests {
        /// Sends to the destinations through `destination_sender`.
        fn with_destination_sender(
            mut self,
            destination_sender: ServerAlertDestinationSender,
        ) -> Self {
            self.destination_sender = destination_sender;
            self
        }
    }

    #[test]
    fn a_number_is_taken_as_typed_or_as_its_digits() {
        assert_eq!(
            read_phone(" 415-555-1234 ").as_deref(),
            Some("415-555-1234")
        );
        assert_eq!(
            read_phone("+(415) 555 1234").as_deref(),
            Some("+(415) 555 1234")
        );
        assert_eq!(
            read_phone("+44 20 7946 0958").as_deref(),
            Some("+442079460958")
        );
        assert_eq!(read_phone("07911 123456").as_deref(), Some("07911123456"));
        assert_eq!(read_phone("call me"), None);
        assert_eq!(read_phone("+1 23"), None);
        assert_eq!(read_phone(&"1".repeat(35)), None);
        assert_eq!(read_phone(""), None);
    }

    #[test]
    fn the_test_says_what_it_is_from() {
        let (title, body) = server_alert_test_text("status.example.com");
        assert_eq!(title, "Test outage notification from status.example.com");
        assert_eq!(
            body,
            "A test from status.example.com: master admins are told this way when its email, probes or datastores stop working."
        );
    }

    #[test]
    fn each_result_is_answered_as_the_card_reads_it() {
        let results = vec![
            ServerAlertTestResult::of(ServerAlertChannel::Push, SendOutcome::refused("")),
            ServerAlertTestResult::of(ServerAlertChannel::MasterAdmins, SendOutcome::took()),
        ];
        assert_eq!(
            test_answer(&results),
            json!({"results": [
                {"channel": "push", "took": false, "said": "No reason was given."},
                {"channel": "masterAdmins", "took": true, "said": null},
            ]})
        );
    }

    #[tokio::test]
    async fn live_pg_server_alert_tests_covers_channels_refusals_and_not_served(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dummy_dest = ServerAlertDestination {
            id: "d1".into(),
            kind: DestinationKind::Webhook,
            name: "Hook".into(),
            url: "http://127.0.0.1:1/hook".into(),
            secret: String::new(),
            key: String::new(),
            region: DestinationRegion::Us,
            project_id: String::new(),
            on_call_policy_id: String::new(),
            added_at: String::new(),
        };
        let not_served = NotServedServerAlertTests;
        assert_eq!(
            not_served.read_answer().await,
            json!({ "reach": Value::Null, "told": Value::Null })
        );
        assert_eq!(
            not_served.send_test(None).await,
            Err(SERVER_ALERT_TESTS_NOT_SERVED.to_string())
        );
        let ns_dest = not_served.send_destination_test(&dummy_dest).await;
        assert!(!ns_dest.took);
        assert_eq!(ns_dest.said.as_deref(), Some(SERVER_ALERT_TESTS_NOT_SERVED));

        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let (mail_svc, sent) = capture_mail_service(&pool, false);
        let deps = test_deps(pool.clone()).with_mail_service(mail_svc);

        // Configure invalid SMS + invalid admin email + push enabled in GlobalConfig
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "serverAlertPhoneNumber", "isServerAlertPushOn", "adminNotificationEmail", "version")
               VALUES ($1, 'not-a-phone', TRUE, 'not-an-email', 1)
               ON CONFLICT ("_id") DO UPDATE
               SET "serverAlertPhoneNumber" = 'not-a-phone',
                   "isServerAlertPushOn" = TRUE,
                   "adminNotificationEmail" = 'not-an-email'"#,
        )
        .bind(Uuid::nil())
        .execute(&pool)
        .await?;

        let live = LiveServerAlertTests::new(deps.clone())
            .with_destination_sender(ServerAlertDestinationSender::new(&deps));
        let answer = live.read_answer().await;
        assert!(answer.is_object());

        // Missing requester email -> MasterAdmins refused with NO_OWN_EMAIL; SMS/Email refused too!
        let r1 = live.send_test(None).await?;
        assert!(r1
            .iter()
            .any(|r| r.channel == ServerAlertChannel::Push && !r.took));
        assert!(r1.iter().any(
            |r| r.channel == ServerAlertChannel::Sms && r.said.as_deref() == Some(NOT_A_NUMBER)
        ));
        assert!(r1
            .iter()
            .any(|r| r.channel == ServerAlertChannel::Email
                && r.said.as_deref() == Some(NOT_AN_EMAIL)));
        assert!(r1
            .iter()
            .any(|r| r.channel == ServerAlertChannel::MasterAdmins
                && r.said.as_deref() == Some(NO_OWN_EMAIL)));

        // Valid SMS + valid admin email + valid requester email -> exercises send_sms & send_email paths!
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "serverAlertPhoneNumber" = '+14155551234',
                   "adminNotificationEmail" = 'admin@example.com'
               WHERE "_id" = $1"#,
        )
        .bind(Uuid::nil())
        .execute(&pool)
        .await?;
        let r2 = live.send_test(Some("owner@example.com")).await?;
        assert!(r2
            .iter()
            .any(|r| r.channel == ServerAlertChannel::Email && r.took));
        assert!(r2
            .iter()
            .any(|r| r.channel == ServerAlertChannel::MasterAdmins && r.took));
        assert_eq!(sent.lock().await.len(), 2);

        // Destination test delegates cleanly (SSRF-blocked loopback returns took=false).
        let d_res = live.send_destination_test(&dummy_dest).await;
        assert!(!d_res.took);

        // Broken pool exercises send_test error mapping.
        let bad_pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(100))
            .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;
        let bad_live = LiveServerAlertTests::new(test_deps(bad_pool));
        assert!(bad_live.send_test(None).await.is_err());

        Ok(())
    }
}
