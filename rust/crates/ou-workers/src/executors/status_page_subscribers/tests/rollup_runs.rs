//! Whom a run sends the collected emails to, and what it leaves out (#17628); and that what an
//! email could not bring waits for the next one (#17768).

use super::subscribed::TestResult;
use super::*;
use crate::test_helpers::mail_service_over;
use async_trait::async_trait;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailTransports};
use ou_notifications::email_settings::SendGridConfig;
use std::time::Duration as StdDuration;
use tokio::sync::Notify;

const CREATED: &str = "Send incident created notification when I am the owner of the incident";
const RESOLVED: &str =
    "Send incident state changed notification when I am the owner of the incident";

/// What the mail server does with an email.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Answer {
    #[default]
    Takes,
    IsAway,
    /// It has no such mailbox.
    Refuses,
    /// It is busy whenever it is asked for this address.
    IsBusyFor(&'static str),
    /// It takes the email and never says a word.
    IsSilent,
}

/// A mail server that does as it is told, and keeps the address and the subject of every email
/// it took.
#[derive(Debug, Clone, Default)]
struct MailServer {
    answer: Arc<TokioMutex<Answer>>,
    taken: Arc<TokioMutex<Vec<(String, String)>>>,
    /// An email was handed over while it was silent.
    is_asked: Arc<Notify>,
}

impl MailServer {
    async fn now(&self, answer: Answer) {
        *self.answer.lock().await = answer;
    }
}

#[async_trait]
impl MailTransport for MailServer {
    fn provider_name(&self) -> &'static str {
        "worker-test-server"
    }

    async fn send_mail(&self, email: &EmailMessage) -> Result<Option<String>, EmailError> {
        let answer = *self.answer.lock().await;
        let says = |code: u16, words: &str| EmailError::Smtp {
            response_code: Some(code),
            response: format!("{code} {words}"),
            message: words.to_owned(),
            refused_inline_images: false,
        };
        match answer {
            Answer::IsAway => {
                return Err(EmailError::Transport("connection refused".to_owned()));
            }
            Answer::Refuses => return Err(says(550, "mailbox unavailable")),
            Answer::IsBusyFor(address) if email.to == address => {
                return Err(says(450, "mailbox busy"));
            }
            Answer::IsSilent => {
                self.is_asked.notify_one();
                return std::future::pending().await;
            }
            Answer::Takes | Answer::IsBusyFor(_) => {}
        }
        let taken = (email.to.clone(), email.subject.clone());
        self.taken.lock().await.push(taken);
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for MailServer {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<StdDuration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(self.clone()))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(self.clone())
    }
}

/// Owners in one project of whom notifications are held back, and a job whose minutes are the
/// test's.
struct Storm {
    pool: PgPool,
    deps: ExecutorDeps,
    mail_server: MailServer,
    project: String,
    team: String,
    started: DateTime<Utc>,
}

impl Storm {
    async fn begins(pool: &PgPool) -> TestResult<Self> {
        let project = seed_row(pool, "", "Project", json!({ "name": "Shop" })).await?;
        let team = seed_row(pool, &project, "Team", json!({ "name": "Owners" })).await?;
        let mail_server = MailServer::default();
        let mail = mail_service_over(pool, Arc::new(mail_server.clone()));
        Ok(Self {
            pool: pool.clone(),
            deps: test_deps(pool.clone()).with_mail_service(mail),
            mail_server,
            project,
            team,
            started: Utc
                .with_ymd_and_hms(2026, 9, 3, 12, 0, 0)
                .single()
                .ok_or("a time")?,
        })
    }

    /// Somebody whose emails of both kinds are on; their address is `person-3@example.com`.
    async fn owner(&self, number: i64) -> TestResult<String> {
        let address = format!("person-{number}@example.com");
        let user = json!({ "name": "Owner", "email": address });
        let user = seed_row(&self.pool, "", "User", user).await?;
        for (table, mut row) in [
            (
                "TeamMember",
                json!({ "teamId": self.team, "hasAcceptedInvitation": true }),
            ),
            (
                "UserEmail",
                json!({ "email": address, "verificationCode": "1", "isVerified": true }),
            ),
            (
                "UserNotificationSetting",
                json!({ "eventType": CREATED, "alertByEmail": true }),
            ),
            (
                "UserNotificationSetting",
                json!({ "eventType": RESOLVED, "alertByEmail": true }),
            ),
        ] {
            row["userId"] = json!(user);
            seed_row(&self.pool, &self.project, table, row).await?;
        }
        Ok(user)
    }

    /// `seconds` after the storm began, a notification to an owner is held back.
    async fn held_back(&self, seconds: i64, event: &str, number: i64, user: &str) -> TestResult {
        let row = json!({
            "userId": user,
            "toEmail": format!("person-{number}@example.com"),
            "eventType": event,
            "rollupCategory": "incidents",
            "subject": event,
            "createdAt": self.started + ChronoDuration::seconds(seconds),
        });
        let table = "UserNotificationEmailRollupItem";
        seed_row(&self.pool, &self.project, table, row).await?;
        Ok(())
    }

    /// The run of a minute of the storm: to whom it sent what, and why it failed.
    async fn run(&self, minute: i64) -> TestResult<(Vec<(String, String)>, Option<String>)> {
        let report = CronRunReport::new();
        let now = self.started + ChronoDuration::minutes(minute);
        flush_rollups_due_at(&self.deps, &JobDeadline::none(), &report, now).await?;
        let sent = std::mem::take(&mut *self.mail_server.taken.lock().await);
        let failure = report.into_failure().map(|failure| failure.to_string());
        Ok((sent, failure))
    }

    /// How each batch ended, the first one first.
    async fn batches(&self) -> TestResult<Vec<String>> {
        let ended = r#"SELECT "status" FROM "UserNotificationEmailRollupBatch"
                       ORDER BY "claimEpochStartsAt", "createdAt""#;
        Ok(sqlx::query_scalar(ended).fetch_all(&self.pool).await?)
    }

    async fn still_held_back(&self) -> TestResult<i64> {
        let count =
            r#"SELECT COUNT(*) FROM "UserNotificationEmailRollupItem" WHERE "sentAt" IS NULL"#;
        Ok(sqlx::query_scalar(count).fetch_one(&self.pool).await?)
    }
}

/// More people than one run serves, and all of them busy: those a run left out come first in the
/// next one.
#[tokio::test]
async fn whoever_a_run_leaves_out_comes_first_in_the_next() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let storm = Storm::begins(&pool).await?;
    let left_out = 5;
    let people = EMAIL_ROLLUP_MAX_BUCKETS_PER_TICK + left_out;
    let mut users = Vec::new();
    for number in 0..people {
        let user = storm.owner(number).await?;
        storm.held_back(number, CREATED, number, &user).await?;
        users.push(user);
    }
    let address = |number: i64| format!("person-{number}@example.com");
    let to = |sent: Vec<(String, String)>| -> Vec<String> {
        sent.into_iter().map(|(to, _)| to).collect()
    };

    let (sent, _) = storm.run(10).await?;
    let first: Vec<String> = (0..EMAIL_ROLLUP_MAX_BUCKETS_PER_TICK)
        .map(address)
        .collect();
    assert_eq!(to(sent), first);

    // Everybody who had an email has more waiting than went into it, from before the others'.
    for (number, user) in (0..EMAIL_ROLLUP_MAX_BUCKETS_PER_TICK).zip(&users) {
        storm.held_back(-60, RESOLVED, number, user).await?;
    }
    let (sent, _) = storm.run(11).await?;
    let second: Vec<String> = (EMAIL_ROLLUP_MAX_BUCKETS_PER_TICK..people)
        .map(address)
        .collect();
    assert_eq!(to(sent), second, "one email in five minutes to anybody");

    // And in the next five minutes they are the first again.
    let (sent, failure) = storm.run(15).await?;
    let mut again = to(sent);
    again.sort();
    let mut expected = first;
    expected.sort();
    assert_eq!((again, failure), (expected, None));
    assert_eq!(storm.still_held_back().await?, 0);
    Ok(())
}

/// The emails of an event that were turned off while they were held back are left out, also when
/// they were the last ones that were on.
#[tokio::test]
async fn what_was_turned_off_meanwhile_is_left_out() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let storm = Storm::begins(&pool).await?;
    let user = storm.owner(1).await?;
    let turn_off = |event: &'static str| {
        sqlx::query(
            r#"UPDATE "UserNotificationSetting" SET "alertByEmail" = FALSE WHERE "eventType" = $1"#,
        )
        .bind(event)
        .execute(&pool)
    };

    storm.held_back(0, CREATED, 1, &user).await?;
    storm.held_back(1, RESOLVED, 1, &user).await?;
    turn_off(RESOLVED).await?;
    let (sent, _) = storm.run(6).await?;
    let only_created = format!("[Shop] 1 notification: {CREATED}");
    assert_eq!(sent, [("person-1@example.com".to_owned(), only_created)]);

    storm.held_back(400, CREATED, 1, &user).await?;
    turn_off(CREATED).await?;
    let (sent, failure) = storm.run(12).await?;
    assert_eq!((sent, failure), (Vec::new(), None));
    assert_eq!(storm.still_held_back().await?, 0, "it is not sent later");
    let ended: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "status", "statusMessage" FROM "UserNotificationEmailRollupBatch"
           ORDER BY "claimEpochStartsAt""#,
    )
    .fetch_all(&pool)
    .await?;
    let ended: Vec<(&str, &str)> = ended
        .iter()
        .map(|(status, message)| (status.as_str(), message.as_str()))
        .collect();
    assert_eq!(
        ended,
        [
            ("Sent", "Rollup digest email sent."),
            (
                "Skipped",
                "The user has turned the emails of these notifications off."
            ),
        ]
    );
    let made_by: Vec<Option<String>> = sqlx::query_scalar(
        r#"SELECT DISTINCT "createdByActorType" FROM "UserNotificationEmailRollupBatch""#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(made_by, [Some("System".to_owned())]);
    Ok(())
}

/// When the database cannot say whether somebody still gets their emails, these wait for the
/// next run.
#[tokio::test]
async fn nothing_is_lost_when_a_read_fails() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let storm = Storm::begins(&pool).await?;
    let user = storm.owner(1).await?;
    let asked_of = [
        "TeamMember",
        "UserEmail",
        "UserNotificationSetting",
        "Project",
    ];
    for (table, minute) in asked_of.into_iter().zip((0..).step_by(10)) {
        storm.held_back(minute * 60, CREATED, 1, &user).await?;
        let rename = |from: &str, to: &str| {
            sqlx::AssertSqlSafe(format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#))
        };
        sqlx::query(rename(table, "NotReadable"))
            .execute(&pool)
            .await?;
        let (sent, failure) = storm.run(minute + 6).await?;
        assert!(sent.is_empty(), "{table}: {sent:?}");
        let failure = failure.ok_or("the run says that it failed")?;
        assert!(failure.contains("1 of 1 recipients failed"), "{failure}");
        assert_eq!(storm.still_held_back().await?, 1, "{table}");

        sqlx::query(rename("NotReadable", table))
            .execute(&pool)
            .await?;
        let (sent, failure) = storm.run(minute + 7).await?;
        assert_eq!((sent.len(), failure), (1, None), "{table}");
        assert_eq!(storm.still_held_back().await?, 0, "{table}");
    }
    Ok(())
}

/// The mail server is away for ten minutes: everybody has what was held back in one email as soon
/// as it is there again, once, with what came meanwhile.
#[tokio::test]
async fn a_mail_server_that_is_away_costs_nobody_a_notice() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let storm = Storm::begins(&pool).await?;
    let user = storm.owner(1).await?;
    storm.held_back(0, CREATED, 1, &user).await?;
    storm.held_back(1, RESOLVED, 1, &user).await?;

    storm.mail_server.now(Answer::IsAway).await;
    for minute in [6, 11] {
        let (sent, failure) = storm.run(minute).await?;
        assert!(sent.is_empty(), "{sent:?}");
        let failure = failure.ok_or("the run says that it failed")?;
        assert!(failure.contains("1 of 1 recipients failed"), "{failure}");
        assert!(failure.contains("connection refused"), "{failure}");
        assert_eq!(storm.still_held_back().await?, 2, "minute {minute}");
        // Its next try is in the next five minutes.
        assert_eq!(storm.run(minute + 1).await?, (Vec::new(), None));
    }

    storm.mail_server.now(Answer::Takes).await;
    storm.held_back(600, CREATED, 1, &user).await?;
    let (sent, failure) = storm.run(16).await?;
    assert_eq!(failure, None);
    let [(to, subject)] = sent.as_slice() else {
        return Err(format!("one email: {sent:?}").into());
    };
    assert_eq!(to, "person-1@example.com");
    assert!(subject.starts_with("[Shop] 3 notifications"), "{subject}");
    assert_eq!(storm.still_held_back().await?, 0);
    assert_eq!(storm.run(21).await?, (Vec::new(), None));
    assert_eq!(storm.batches().await?, ["Failed", "Failed", "Sent"]);
    Ok(())
}

/// Nothing is tried for ever: what a mail server that is away did not take in a day is given up,
/// and what it refuses after an hour.
#[tokio::test]
async fn an_email_is_not_tried_for_ever() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let storm = Storm::begins(&pool).await?;
    let user = storm.owner(1).await?;
    let mut held_back_at = 0;
    for (answer, minutes) in [(Answer::IsAway, 24 * 60), (Answer::Refuses, 60)] {
        storm.mail_server.now(answer).await;
        storm
            .held_back(held_back_at * 60, CREATED, 1, &user)
            .await?;
        let last = held_back_at + minutes;
        for (minute, waits) in [(held_back_at + 10, 1), (last - 5, 1), (last + 5, 0)] {
            let (sent, failure) = storm.run(minute).await?;
            assert!(sent.is_empty() && failure.is_some(), "{answer:?}: {sent:?}");
            let left = storm.still_held_back().await?;
            assert_eq!(left, waits, "{answer:?}, minute {minute}");
        }
        held_back_at = last + 60;
    }

    storm.mail_server.now(Answer::Takes).await;
    assert_eq!(storm.run(held_back_at).await?, (Vec::new(), None));
    Ok(())
}

/// The server is stopped while the mail server has an email: nobody knows whether it went out, so
/// the notifications go out again once that run must be over.
#[tokio::test]
async fn what_a_stopped_server_was_sending_goes_out_later() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let storm = Storm::begins(&pool).await?;
    let user = storm.owner(1).await?;
    storm.held_back(0, CREATED, 1, &user).await?;

    storm.mail_server.now(Answer::IsSilent).await;
    tokio::select! {
        ended = storm.run(6) => return Err(format!("{:?}", ended?).into()),
        () = storm.mail_server.is_asked.notified() => {}
    }
    storm.mail_server.now(Answer::Takes).await;
    assert_eq!(storm.still_held_back().await?, 1);
    // In the next five minutes it may still be on its way.
    assert_eq!(storm.run(11).await?, (Vec::new(), None));

    let (sent, failure) = storm.run(17).await?;
    assert_eq!((sent.len(), failure), (1, None), "{sent:?}");
    assert_eq!(storm.still_held_back().await?, 0);
    assert_eq!(storm.run(22).await?, (Vec::new(), None));
    Ok(())
}

/// The database does not take the note that an email went out: the note is written a moment
/// later, and the email goes out once.
#[tokio::test]
async fn an_email_whose_note_fails_once_goes_out_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let storm = Storm::begins(&pool).await?;
    let user = storm.owner(1).await?;
    storm.held_back(0, CREATED, 1, &user).await?;
    for statement in [
        "CREATE SEQUENCE notes_tried",
        r#"CREATE FUNCTION fail_first_note() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN
               IF nextval('notes_tried') = 1 THEN
                   RAISE EXCEPTION 'the test fails this note';
               END IF;
               RETURN NEW;
           END $$"#,
        r#"CREATE TRIGGER fail_first_note BEFORE UPDATE ON "UserNotificationEmailRollupBatch"
           FOR EACH ROW EXECUTE FUNCTION fail_first_note()"#,
    ] {
        sqlx::query(statement).execute(&pool).await?;
    }

    let (sent, failure) = storm.run(6).await?;
    assert_eq!((sent.len(), failure), (1, None), "{sent:?}");
    let tried: i64 = sqlx::query_scalar("SELECT last_value FROM notes_tried")
        .fetch_one(&pool)
        .await?;
    assert_eq!(tried, 2);
    assert_eq!(storm.still_held_back().await?, 0);
    assert_eq!(storm.run(11).await?, (Vec::new(), None));
    assert_eq!(storm.batches().await?, ["Sent"]);
    Ok(())
}

/// Somebody whose mailbox is busy waited longest: the others have their emails in the same run,
/// and come first in the next one.
#[tokio::test]
async fn one_email_that_fails_holds_up_nobody_else() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let storm = Storm::begins(&pool).await?;
    let mut users = Vec::new();
    for number in 1..=3 {
        users.push(storm.owner(number).await?);
    }
    let everybody_waits = async |from: i64| -> TestResult {
        for (number, user) in (1..).zip(&users) {
            storm
                .held_back(from + number, CREATED, number, user)
                .await?;
        }
        Ok(())
    };
    let to = |sent: Vec<(String, String)>| -> Vec<String> {
        sent.into_iter().map(|(to, _)| to).collect()
    };
    let [first, second, third] = [1, 2, 3].map(|number| format!("person-{number}@example.com"));

    let busy = Answer::IsBusyFor("person-1@example.com");
    storm.mail_server.now(busy).await;
    everybody_waits(0).await?;
    let (sent, failure) = storm.run(6).await?;
    assert_eq!(to(sent), [second.clone(), third.clone()]);
    let failure = failure.ok_or("the run says that it failed")?;
    assert!(failure.contains("1 of 3 recipients failed"), "{failure}");
    assert_eq!(storm.still_held_back().await?, 1);

    storm.mail_server.now(Answer::Takes).await;
    everybody_waits(60).await?;
    let (sent, failure) = storm.run(11).await?;
    assert_eq!((to(sent), failure), (vec![second, third, first], None));
    assert_eq!(storm.still_held_back().await?, 0);
    Ok(())
}
