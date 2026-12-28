//! The emails that a master admin sends to everybody who has an account, over PostgreSQL. The job
//! that sends one runs here as the worker runs it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ou_cache::LocalCacheBackend;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{EmailServer, SendGridConfig};
use ou_notifications::emails_to_all_users::{
    EmailRun, EmailToAllUsers, EmailsToAllUsers, LeftOut, SEND_EMAIL_TO_ALL_USERS_JOB,
};
use ou_testkit::TestPgDatabase;
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::{DeadlineReason, JobDeadline};
use ou_workers::{register_executors, ExecutorDeps, WorkerRuntime};
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::router_support::{mail_service_through, until, BoxError, TestResult};

const MINUTE: Duration = Duration::from_secs(60);

/// What the mail server does with an email.
enum Answer {
    Takes,
    Refuses(EmailError),
    /// It hangs, and never answers.
    Hangs,
}

/// What the mail server does with an email, by whom it is for.
type Answers = fn(&str) -> Answer;

/// The mail server, which answers by whom an email is for.
#[derive(Debug, Clone)]
struct Post {
    taken: Arc<Mutex<Vec<EmailMessage>>>,
    answers: Arc<Mutex<Answers>>,
    hangs: Arc<AtomicBool>,
}

impl Post {
    fn answers(&self, answer: Answers) {
        *self.answers.lock() = answer;
    }

    /// Whom the emails are for that it took, in alphabetical order.
    fn taken_for(&self) -> Vec<String> {
        let taken = self.taken.lock();
        let mut readers: Vec<String> = taken.iter().map(|email| email.to.clone()).collect();
        readers.sort();
        readers
    }
}

#[async_trait]
impl MailTransport for Post {
    fn provider_name(&self) -> &'static str {
        "Post"
    }

    async fn send_mail(&self, email: &EmailMessage) -> Result<Option<String>, EmailError> {
        let answer = *self.answers.lock();
        match answer(&email.to) {
            Answer::Takes => self.taken.lock().push(email.clone()),
            Answer::Refuses(error) => return Err(error),
            Answer::Hangs => {
                self.hangs.store(true, Ordering::SeqCst);
                std::future::pending().await
            }
        }
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for Post {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(self.clone()))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(self.clone())
    }
}

fn takes_all(_: &str) -> Answer {
    Answer::Takes
}

fn is_away(_: &str) -> Answer {
    Answer::Refuses(EmailError::Transport("Connection refused".to_string()))
}

/// A refusal of the reader, as the mail server words it.
fn refuses_the_reader(code: u16, words: &str) -> Answer {
    Answer::Refuses(EmailError::Smtp {
        response_code: Some(code),
        response: words.to_string(),
        message: format!("Can't send mail - all recipients were rejected: {words}"),
        refused_inline_images: false,
    })
}

struct Server {
    _db: TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    post: Post,
    mail: Arc<MailService>,
    emails: EmailsToAllUsers,
}

impl Server {
    /// A server with this many accounts: user1@example.com and so on, who are emailed in this
    /// order. `None` where the tests have no database.
    async fn with_accounts(count: i32) -> Result<Option<Self>, BoxError> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let post = Post {
            taken: Arc::default(),
            answers: Arc::new(Mutex::new(takes_all)),
            hangs: Arc::default(),
        };
        let mail = mail_service_through(
            Arc::new(post.clone()),
            &service,
            "https://oneuptime.example.com",
        );
        let server = Self {
            _db: db,
            emails: EmailsToAllUsers::new(pool.clone()),
            pool,
            service,
            post,
            mail,
        };
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug")
               SELECT ('00000000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid, 1,
                      'user' || n || '@example.com', 'user' || n
               FROM generate_series(1, $1) n"#,
        )
        .bind(count)
        .execute(&server.pool)
        .await?;
        Ok(Some(server))
    }

    async fn sql(&self, statement: &'static str) -> Result<u64, sqlx::Error> {
        let done = sqlx::query(statement).execute(&self.pool).await?;
        Ok(done.rows_affected())
    }

    /// Writes down an email to everybody, and answers what its job is about.
    async fn write_down(&self) -> Result<Value, BoxError> {
        let asked_by = Uuid::parse_str("00000000-0000-4000-8000-000000000001")?;
        self.emails
            .write_down("News", "Hello **all**", Some(asked_by))
            .await?;
        let jobs: Vec<Value> = sqlx::query_scalar(
            r#"SELECT "payload" FROM "ou_jobs" WHERE "payload" ->> 'jobName' = $1"#,
        )
        .bind(SEND_EMAIL_TO_ALL_USERS_JOB)
        .fetch_all(&self.pool)
        .await?;
        let [job] = jobs.as_slice() else {
            return Err(format!("one job sends it: {jobs:?}").into());
        };
        Ok(job.clone())
    }

    /// Runs `job`, and answers how long it then waits: `None` once it is done.
    async fn run(&self, job: &Value) -> Result<Option<Duration>, BoxError> {
        self.run_until(job, &JobDeadline::none()).await
    }

    /// [`Self::run`] on a server that stops at this `shutdown`.
    async fn run_until(
        &self,
        job: &Value,
        shutdown: &JobDeadline,
    ) -> Result<Option<Duration>, BoxError> {
        let cache = Arc::new(LocalCacheBackend::new(1_000));
        let deps = ExecutorDeps::new(self.pool.clone(), Arc::clone(&self.service), cache)
            .with_mail_service(Arc::clone(&self.mail));
        let (_, mut registry) = WorkerRuntime::default_in_memory_executors();
        register_executors(&mut registry, &deps);
        let mut extra = registry.extra_jobs().iter().copied();
        let spec = extra
            .find(|spec| spec.name == SEND_EMAIL_TO_ALL_USERS_JOB)
            .ok_or("the worker knows the job")?;
        let ctx = WorkerJobContext::new(spec.name, spec.queue, job.clone(), JobDeadline::none())
            .with_shutdown(shutdown.clone());
        match registry.resolve(spec).execute(spec, &ctx).await {
            Ok(_) => Ok(None),
            Err(HandlerError::NotItsTurn { wait, .. }) => Ok(Some(wait)),
            Err(error) => Err(error.into()),
        }
    }

    /// What the admin's page shows of the one email.
    async fn shown(&self) -> Result<EmailToAllUsers, BoxError> {
        let emails = self.emails.newest().await?;
        let [email] = emails.as_slice() else {
            return Err(format!("one email: {emails:?}").into());
        };
        Ok(email.clone())
    }

    /// Lets the time pass that somebody waits for another try.
    async fn time_passes(&self) -> Result<(), sqlx::Error> {
        self.sql(r#"UPDATE "ou_emails_to_all_users_readers" SET "due_at" = now()"#)
            .await
            .map(|_| ())
    }
}

fn counts(email: &EmailToAllUsers) -> (i64, i64, i64) {
    (email.sent, email.waiting, email.failed)
}

/// The server stops after the first hundred, then an account is made and three are deleted. The
/// next one emails exactly the others.
#[tokio::test]
async fn everybody_is_emailed_once_although_the_server_stops_on_the_way() -> TestResult {
    let server = ou_testkit::or_skip!(Server::with_accounts(150).await?);
    server
        .sql(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug", "deletedAt")
               VALUES (gen_random_uuid(), 1, 'long-gone@example.com', 'long-gone', now())"#,
        )
        .await?;
    server
        .sql(r#"UPDATE "User" SET "name" = 'Ada Smith' WHERE "email" = 'user1@example.com'"#)
        .await?;
    let job = server.write_down().await?;
    let email = server.shown().await?;
    assert_eq!(email.subject, "News");
    assert_eq!(email.asked_by.as_deref(), Some("Ada Smith"));
    assert_eq!(counts(&email), (0, 150, 0));

    let stops = || server.post.taken.lock().len() >= 100;
    let run = server.emails.send_on(&server.mail, &job, &stops).await?;
    let stopped = EmailRun {
        sent: 100,
        goes_on_after: Some(Duration::ZERO),
    };
    assert_eq!(run, stopped);
    assert_eq!(counts(&server.shown().await?), (100, 50, 0));

    for change in [
        r#"INSERT INTO "User" ("_id", "version", "email", "slug")
           VALUES (gen_random_uuid(), 1, 'new@example.com', 'new')"#,
        r#"DELETE FROM "User" WHERE "email" = 'user120@example.com'"#,
        r#"UPDATE "User" SET "deletedAt" = now()
           WHERE "email" IN ('user5@example.com', 'user130@example.com')"#,
    ] {
        assert!(server.sql(change).await? > 0, "{change}");
    }
    assert_eq!(server.run(&job).await?, None);
    let mut expected: Vec<String> = (1..=150)
        .filter(|n| ![120, 130].contains(n))
        .map(|n| format!("user{n}@example.com"))
        .collect();
    expected.sort();
    assert_eq!(server.post.taken_for(), expected);
    assert_eq!(counts(&server.shown().await?), (148, 0, 0));
    let taken = server.post.taken.lock().first().cloned();
    let taken = taken.ok_or("no email")?;
    assert_eq!(taken.subject, "News");
    assert!(
        taken.html.contains("<strong>all</strong>"),
        "{}",
        taken.html
    );

    // It has come to its end.
    assert_eq!(server.run(&job).await?, None);
    assert_eq!(server.post.taken_for().len(), 148);
    Ok(())
}

/// Nobody can say whether an email arrived that the server ended at, or that the mail server gave
/// no answer to. It is not sent again, and the admin reads whose it was.
#[tokio::test]
async fn an_email_that_may_have_arrived_is_not_sent_again() -> TestResult {
    let server = ou_testkit::or_skip!(Server::with_accounts(4).await?);
    let job = server.write_down().await?;
    server.post.answers(|address| match address {
        "user2@example.com" => Answer::Hangs,
        _ => Answer::Takes,
    });
    tokio::select! {
        ended = server.run(&job) => return Err(format!("it hangs: {ended:?}").into()),
        () = until(|| server.post.hangs.load(Ordering::SeqCst)) => {}
    }
    server.post.answers(|address| match address {
        "user3@example.com" => Answer::Refuses(EmailError::Unanswered("No answer".to_string())),
        _ => Answer::Takes,
    });
    assert_eq!(server.run(&job).await?, Some(MINUTE));
    assert_eq!(server.run(&job).await?, None);
    assert_eq!(
        server.post.taken_for(),
        ["user1@example.com", "user4@example.com"]
    );
    let shown = server.shown().await?;
    assert_eq!(counts(&shown), (2, 0, 2));
    let left_out = |email: &str, why: Option<&str>| LeftOut {
        email: email.to_string(),
        why: why.map(str::to_string),
        may_have_it: true,
    };
    let expected = [
        left_out("user2@example.com", None),
        left_out("user3@example.com", Some("No answer")),
    ];
    assert_eq!(shown.left_out, expected);
    Ok(())
}

/// While the mail server is away, everybody waits and the admin reads why. Neither that nor a
/// moment without the accounts, nor a server that stops, costs anybody their email.
#[tokio::test]
async fn an_email_waits_for_a_mail_server_that_is_away() -> TestResult {
    let server = ou_testkit::or_skip!(Server::with_accounts(3).await?);
    let job = server.write_down().await?;
    server.post.answers(is_away);
    assert_eq!(server.run(&job).await?, Some(MINUTE));
    assert_eq!(server.run(&job).await?, Some(2 * MINUTE));
    let shown = server.shown().await?;
    assert_eq!(counts(&shown), (0, 3, 0));
    let why = shown.waits_because.ok_or("no reason")?;
    assert!(why.contains("Connection refused"), "{why}");
    assert!(shown.waits_until.is_some());

    server.post.answers(takes_all);
    server
        .sql(r#"ALTER TABLE "User" RENAME TO "Accounts""#)
        .await?;
    let failed = server.run(&job).await;
    assert!(failed.is_err(), "{failed:?}");
    server
        .sql(r#"ALTER TABLE "Accounts" RENAME TO "User""#)
        .await?;
    let shutdown = JobDeadline::none();
    shutdown.end(DeadlineReason::Shutdown("The server stops".to_string()));
    let stopped = server.run_until(&job, &shutdown).await?;
    assert_eq!(stopped, Some(Duration::ZERO));
    assert!(server.post.taken_for().is_empty());

    // The first two were tried before, and have their next try in a minute.
    let wait = server.run(&job).await?.ok_or("nobody waits")?;
    assert!(wait <= MINUTE, "{wait:?}");
    assert_eq!(server.post.taken_for(), ["user3@example.com"]);
    let shown = server.shown().await?;
    assert_eq!((counts(&shown), shown.waits_because), ((1, 2, 0), None));
    server.time_passes().await?;
    assert_eq!(server.run(&job).await?, None);
    assert_eq!(
        server.post.taken_for(),
        [
            "user1@example.com",
            "user2@example.com",
            "user3@example.com"
        ]
    );
    assert_eq!(counts(&server.shown().await?), (3, 0, 0));
    Ok(())
}

/// An address that the mail server refuses is left out, with its words. A mailbox that is full has
/// time to empty, and neither holds up anybody else.
#[tokio::test]
async fn an_address_that_is_refused_is_left_out_and_counted() -> TestResult {
    let server = ou_testkit::or_skip!(Server::with_accounts(5).await?);
    server
        .sql(r#"UPDATE "User" SET "email" = 'nobody' WHERE "email" = 'user4@example.com'"#)
        .await?;
    let job = server.write_down().await?;
    server.post.answers(|address| match address {
        "user2@example.com" => refuses_the_reader(550, "550 5.1.1 No such user"),
        "user3@example.com" => refuses_the_reader(452, "452 4.2.2 Mailbox full"),
        _ => Answer::Takes,
    });
    let wait = server.run(&job).await?.ok_or("nobody waits")?;
    assert!(wait <= MINUTE, "{wait:?}");
    assert_eq!(
        server.post.taken_for(),
        ["user1@example.com", "user5@example.com"]
    );
    let shown = server.shown().await?;
    assert_eq!((counts(&shown), &shown.waits_because), ((2, 1, 2), &None));
    let left_out = |email: &str, why: &str| LeftOut {
        email: email.to_string(),
        why: Some(why.to_string()),
        may_have_it: false,
    };
    let expected = [
        left_out("nobody", "Email nobody is not in valid format."),
        left_out(
            "user2@example.com",
            "Can't send mail - all recipients were rejected: 550 5.1.1 No such user",
        ),
    ];
    assert_eq!(shown.left_out, expected);

    server.post.answers(takes_all);
    server.time_passes().await?;
    assert_eq!(server.run(&job).await?, None);
    assert_eq!(
        server.post.taken_for(),
        [
            "user1@example.com",
            "user3@example.com",
            "user5@example.com"
        ]
    );
    assert_eq!(counts(&server.shown().await?), (3, 0, 2));
    Ok(())
}

/// After three days in which the mail server took nothing the email comes to its end, and the
/// admin reads who did not get it and why.
#[tokio::test]
async fn an_email_that_nobody_takes_comes_to_its_end() -> TestResult {
    let server = ou_testkit::or_skip!(Server::with_accounts(2).await?);
    let job = server.write_down().await?;
    server.post.answers(is_away);
    server
        .sql(r#"UPDATE "ou_emails_to_all_users" SET "waits" = 74"#)
        .await?;
    assert_eq!(server.run(&job).await?, None);
    let shown = server.shown().await?;
    assert_eq!(counts(&shown), (0, 0, 2));
    let mut left_out = shown.left_out.iter();
    assert!(left_out.all(|person| person.why.is_some() && !person.may_have_it));

    server.post.answers(takes_all);
    assert_eq!(server.run(&job).await?, None);
    assert!(server.post.taken_for().is_empty());
    Ok(())
}
