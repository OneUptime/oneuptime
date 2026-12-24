//! Emails that are owed until they went out, over PostgreSQL: the job that sends one runs here as
//! the worker runs it.

use std::sync::Arc;

use ou_auth::message_limits::MessageLimits;
use ou_auth::passkeys::InMemoryChallengeStore;
use ou_auth::pg_store::PgIdentityStore;
use ou_auth::private_user_invitations::IdentityPrivateUserInvitations;
use ou_auth::{AuthConfig, HttpProtocol};
use ou_cache::LocalCacheBackend;
use ou_db_pg::private_user_invitations::PrivateUserInvitationsRelay;
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_notifications::email::EmailMessage;
use ou_notifications::email_service::MailService;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::owed_emails::{OwedEmail, SEND_OWED_EMAIL_JOB};
use ou_notifications::NotificationAccountMailer;
use ou_testkit::TestPgDatabase;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::{register_executors, ExecutorDeps, WorkerRuntime};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::router_support::{BoxError, PostOffice, TestResult};

const LINK: &str = "https://oneuptime.example.com/the-link-of-ada";

const SECRET: &str = "a-secret-of-this-test";

struct Server {
    _db: TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    post: Arc<PostOffice>,
    mail: Arc<MailService>,
}

impl Server {
    /// `None` where the tests have no database.
    async fn open() -> Result<Option<Self>, BoxError> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: SECRET.to_string(),
                ..PgServiceConfig::default()
            },
        ));
        let post = Arc::new(PostOffice::default());
        let mail = post.mail_service(&service, "https://oneuptime.example.com");
        Ok(Some(Self {
            _db: db,
            pool,
            service,
            post,
            mail,
        }))
    }

    /// The jobs that wait to send an email.
    async fn jobs(&self) -> Result<Vec<Value>, sqlx::Error> {
        sqlx::query_scalar(r#"SELECT "payload" FROM "ou_jobs" WHERE "payload" ->> 'jobName' = $1"#)
            .bind(SEND_OWED_EMAIL_JOB)
            .fetch_all(&self.pool)
            .await
    }

    /// Runs `job`, and answers how many emails it sent.
    async fn run(&self, job: &Value) -> Result<u64, BoxError> {
        let cache = Arc::new(LocalCacheBackend::new(1_000));
        let deps = ExecutorDeps::new(self.pool.clone(), Arc::clone(&self.service), cache)
            .with_mail_service(Arc::clone(&self.mail));
        let (_, mut registry) = WorkerRuntime::default_in_memory_executors();
        register_executors(&mut registry, &deps);
        let mut extra = registry.extra_jobs().iter().copied();
        let spec = extra
            .find(|spec| spec.name == SEND_OWED_EMAIL_JOB)
            .ok_or("the worker knows the job")?;
        let ctx = WorkerJobContext::new(spec.name, spec.queue, job.clone(), JobDeadline::none());
        let done = registry.resolve(spec).execute(spec, &ctx).await?;
        Ok(done.records_processed)
    }

    /// The one email that waits, which goes out once the mail server is back.
    async fn sent_once_the_mail_server_is_back(&self) -> Result<EmailMessage, BoxError> {
        let jobs = self.jobs().await?;
        let [job] = jobs.as_slice() else {
            return Err(format!("one job sends it: {jobs:?}").into());
        };
        let failure = self.run(job).await.err().ok_or("nothing was sent")?;
        assert!(failure.to_string().contains("4.3.2"), "{failure}");
        self.post.is_busy(None);
        assert_eq!(self.run(job).await?, 1);
        sqlx::query(r#"DELETE FROM "ou_jobs""#)
            .execute(&self.pool)
            .await?;
        let mut sent = self.post.take();
        let email = sent.pop().ok_or("no email")?.email;
        assert!(sent.is_empty(), "{sent:?}");
        Ok(email)
    }

    /// The records' service with its hooks, which have private users emailed as the app does.
    fn with_private_users(&self) -> Result<PgService, BoxError> {
        let config = AuthConfig::new("oneuptime.example.com", HttpProtocol::Https, SECRET);
        let store = PgIdentityStore::new(self.pool.clone(), &config);
        let mail = MailService::clone(&self.mail);
        let mailer = NotificationAccountMailer::new(mail, "https://oneuptime.example.com");
        let relay = PrivateUserInvitationsRelay::new();
        relay.fill(Arc::new(IdentityPrivateUserInvitations::new(
            Arc::new(store),
            Arc::new(InMemoryChallengeStore::new()),
            Arc::new(mailer),
            Arc::new(MessageLimits::default()),
        )));
        let mut hooks = PgHookRegistry::new();
        let deps = ModelHookDeps::new()
            .with_postgres(self.pool.clone())
            .with_private_user_invitations(relay);
        register_model_hooks(&mut hooks, &deps)?;
        Ok(PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: SECRET.to_string(),
                hooks,
                ..PgServiceConfig::default()
            },
        ))
    }
}

/// What tells Ada that something was done with her account.
fn email() -> OwedEmail {
    let envelope = EmailEnvelope {
        subject: "Something was done with your account".to_string(),
        is_subject_literal: true,
        template_type: Some("SimpleMessage.hbs".to_string()),
        vars: Map::from_iter([("message".to_string(), json!(LINK))]),
        ..EmailEnvelope::default()
    };
    OwedEmail::new("ada@example.com", envelope)
}

/// A mail server that is away for a moment keeps nobody from their email, and it comes once. The
/// queue holds neither its address nor its text as they are.
#[tokio::test]
async fn an_email_that_could_not_be_sent_for_a_moment_goes_out_later_and_once() -> TestResult {
    let server = ou_testkit::or_skip!(Server::open().await?);
    server.mail.send_or_owe(&email()).await;
    assert_eq!(server.post.take().len(), 1);
    assert!(server.jobs().await?.is_empty());

    server
        .post
        .is_busy(Some("4.3.2 System not accepting messages"));
    server.mail.send_or_owe(&email()).await;
    let jobs = server.jobs().await?;
    let [job] = jobs.as_slice() else {
        return Err(format!("one job sends it: {jobs:?}").into());
    };
    let kept = job.to_string();
    assert!(!kept.contains("ada@example.com"), "{kept}");
    assert!(!kept.contains("the-link-of-ada"), "{kept}");
    let waits: bool =
        sqlx::query_scalar(r#"SELECT bool_and("available_at" > now()) FROM "ou_jobs""#)
            .fetch_one(&server.pool)
            .await?;
    assert!(waits, "the mail server is given a moment");

    let failure = server.run(job).await.err().ok_or("nothing was sent")?;
    assert!(failure.to_string().contains("4.3.2"), "{failure}");
    server.post.is_busy(None);
    assert_eq!(server.run(job).await?, 1);
    let sent = server.post.take();
    let [sent] = sent.as_slice() else {
        return Err(format!("one email: {sent:?}").into());
    };
    assert_eq!(sent.email.to, "ada@example.com");
    assert!(sent.email.html.contains(LINK), "{}", sent.email.html);
    Ok(())
}

/// The same email would be refused again.
#[tokio::test]
async fn an_email_that_was_refused_is_not_sent_again() -> TestResult {
    let server = ou_testkit::or_skip!(Server::open().await?);
    server.post.refuse(Some("5.1.1 No such mailbox"));
    server.mail.send_or_owe(&email()).await;
    assert!(server.jobs().await?.is_empty());

    let job = server.mail.job_of_owed(&email()).ok_or("no queue")?;
    assert_eq!(server.run(&job.payload).await?, 0);
    Ok(())
}

/// The mail server a status page's emails go through is read when the email is sent.
#[tokio::test]
async fn an_owed_email_goes_through_the_mail_server_of_its_page() -> TestResult {
    let server = ou_testkit::or_skip!(Server::open().await?);
    let project = Uuid::new_v4();
    let acme = json!({ "_id": project, "name": "Acme", "slug": "acme" });
    let own = json!({
        "projectId": project,
        "name": "Acme's mail server",
        "transportType": "SMTP",
        "hostname": "smtp.acme.example",
        "port": 587,
        "username": "status@acme.example",
        "password": "a-made-up-password",
        "fromEmail": "status@acme.example",
        "fromName": "Acme Status",
        "secure": true,
    });
    let mut smtp_config_id = None;
    for (table, row) in [("Project", acme), ("ProjectSMTPConfig", own)] {
        let table = find_table(table).ok_or("no such table")?;
        let row = row.as_object().cloned().unwrap_or_default();
        let created = server
            .service
            .create(table, row, &InteractionProps::root(), Vec::new())
            .await?;
        let id = created.record.get("_id").and_then(Value::as_str);
        smtp_config_id = id.map(str::to_string);
    }
    let of_the_page = OwedEmail {
        project_id: Some(project.to_string()),
        smtp_config_id,
        ..email()
    };
    let job = server.mail.job_of_owed(&of_the_page).ok_or("no queue")?;
    assert_eq!(server.run(&job.payload).await?, 1);
    let through: Vec<Option<String>> = (server.post.take().into_iter())
        .map(|sent| sent.through)
        .collect();
    assert_eq!(through, [Some("smtp.acme.example".to_string())]);
    Ok(())
}

/// The mail server is away while somebody is added to a private status page, and again while their
/// address is changed. Once it is back, they get the link that their password is set with, and the
/// address they had is told that it was changed.
#[tokio::test]
async fn a_private_user_hears_of_their_invitation_and_of_a_new_address_later() -> TestResult {
    let server = ou_testkit::or_skip!(Server::open().await?);
    let service = server.with_private_users()?;
    let root = InteractionProps::root();
    let row = |value: Value| value.as_object().cloned().unwrap_or_default();
    let [project, page, ada] = [(); 3].map(|()| Uuid::new_v4());
    let acme = json!({ "_id": project, "name": "Acme", "slug": "acme" });
    let status = json!({ "_id": page, "projectId": project, "name": "Acme Status", "slug": "s" });
    for (table, columns) in [("Project", acme), ("StatusPage", status)] {
        let table = find_table(table).ok_or("no such table")?;
        let created = server
            .service
            .create(table, row(columns), &root, Vec::new());
        created.await?;
    }

    let away = Some("4.3.2 System not accepting messages");
    server.post.is_busy(away);
    let people = find_table("StatusPagePrivateUser").ok_or("no such table")?;
    let columns = json!({
        "_id": ada, "projectId": project, "statusPageId": page, "email": "ada@example.com",
    });
    service
        .create(people, row(columns), &root, Vec::new())
        .await?;
    let invitation = server.sent_once_the_mail_server_is_back().await?;
    assert_eq!(invitation.to, "ada@example.com");
    assert_eq!(invitation.subject, "You have been invited to Acme Status");
    let link = invitation.html.split("/reset-password/").nth(1);
    let token = link.and_then(|rest| rest.split(['"', '<', ' ', '\n']).next());
    let token = token.ok_or("an invitation without a link")?;
    let kept: Option<String> = sqlx::query_scalar(
        r#"SELECT "resetPasswordToken" FROM "StatusPagePrivateUser"
           WHERE "_id" = $1 AND "resetPasswordExpires" > now() + interval '23 hours'"#,
    )
    .bind(ada)
    .fetch_one(&server.pool)
    .await?;
    assert_eq!(kept, Some(ou_crypto::legacy_hash_bare(token, SECRET)));

    server.post.is_busy(away);
    let columns = json!({ "email": "ada@new.example" });
    service
        .update_one_by_id(people, ada, row(columns), None, &root)
        .await?;
    let notice = server.sent_once_the_mail_server_is_back().await?;
    assert_eq!(notice.to, "ada@example.com");
    assert_eq!(
        notice.subject,
        "Your email address for Acme Status was changed"
    );
    Ok(())
}
