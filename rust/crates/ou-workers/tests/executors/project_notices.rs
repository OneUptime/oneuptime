//! What a project's people are owed about what the project sends with: a workspace that takes no
//! more posts, an account with a phone provider that fails, and a balance for SMS and calls that
//! Auto Recharge could not refill. A later run tells whoever could not be told, and nobody hears
//! of what is over by then.

use std::sync::Arc;

use chrono::Utc;
use ou_config::EnvSource;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_notifications::project_notices::{
    RechargeFailedNotice, BROKEN_CONNECTION_NOTICE_JOB_NAME, FAILING_SENDER_NOTICE_JOB_NAME,
    RECHARGE_FAILED_NOTICE_JOB_NAME,
};
use ou_notifications::project_sending::{
    record_project_sending_outcome, ProjectFailure, ProjectMessage, ProjectSendingOutcome,
};
use ou_notifications::test_mail::TestMail;
use ou_notifications::voice_sms::TelephonyError;
use ou_notifications::workspace_broken_state::{mark_connections_broken, ProjectConnection};
use ou_workers::owed_notices::Notice as _;
use ou_workers::testing::{seed, seed_project};
use ou_workers::ExecutorDeps;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use super::fixtures::{deps, run_waiting_jobs, TestResult};

const ADA: &str = "ada@example.com";
const BEN: &str = "ben@example.com";

/// What the people of Acme are owed.
#[derive(Debug, Clone, Copy)]
enum News {
    /// Slack takes no more posts through this connection.
    Connection(Uuid),
    /// This account with a phone provider sends nothing.
    Account(Uuid),
    /// Auto Recharge could not charge the project.
    Balance,
}

impl News {
    const fn job(self) -> &'static str {
        match self {
            Self::Connection(_) => BROKEN_CONNECTION_NOTICE_JOB_NAME,
            Self::Account(_) => FAILING_SENDER_NOTICE_JOB_NAME,
            Self::Balance => RECHARGE_FAILED_NOTICE_JOB_NAME,
        }
    }

    const fn subject(self) -> &'static str {
        match self {
            Self::Connection(_) => "Slack stopped taking OneUptime's posts for Acme",
            Self::Account(_) => "Twilio config Pages isn't sending for Acme",
            Self::Balance => "ACTION REQUIRED: SMS and Call Recharge Failed for project - Acme",
        }
    }
}

/// The project Acme, which Ada and Ben own.
struct Acme {
    deps: ExecutorDeps,
    mail: TestMail,
    project: Uuid,
}

impl Acme {
    async fn new(pool: &PgPool) -> Result<Self, Box<dyn std::error::Error>> {
        let (deps, _cache) = deps(pool, Vec::new());
        let mail = TestMail::default();
        let service = mail.service(Arc::clone(&deps.service));
        let env = EnvSource::from_pairs([
            ("HOST", "oneuptime.example.com"),
            ("HTTP_PROTOCOL", "https"),
        ]);
        let (project, _) = seed_project(pool, &["ada", "ben"]).await?;
        Ok(Self {
            deps: deps.with_mail_service(service).with_env(env),
            mail,
            project,
        })
    }

    async fn happens(&self, news: News) -> TestResult {
        let (pool, project_id) = (&self.deps.pool, self.project);
        match news {
            News::Connection(id) => {
                let connection = ProjectConnection { id, project_id };
                let slack = WorkspaceType::Slack;
                mark_connections_broken(pool, slack, &[connection], "token_revoked").await;
            }
            News::Account(sender_id) => {
                let refused = TelephonyError::Provider {
                    provider: "Twilio".to_owned(),
                    status_code: 401,
                    message: json!({ "code": 20003, "message": "Authenticate" }).to_string(),
                };
                let outcome = ProjectSendingOutcome {
                    project_id,
                    sender_id,
                    message: ProjectMessage::Sms,
                    failed: Some(ProjectFailure::of_telephony(&refused)),
                    at: Utc::now(),
                };
                record_project_sending_outcome(pool, &outcome).await?;
            }
            News::Balance => {
                let empty = r#"UPDATE "Project"
                               SET "enableAutoRechargeSmsOrCallBalance" = TRUE,
                                   "autoRechargeSmsOrCallByBalanceInUSD" = 25,
                                   "autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD" = 10,
                                   "smsOrCallCurrentBalanceInUSDCents" = 0
                               WHERE "_id" = $1"#;
                sqlx::query(empty).bind(project_id).execute(pool).await?;
                let notice = RechargeFailedNotice {
                    project_id,
                    html: "Please add a payment method.".to_owned(),
                };
                let name = format!("recharge-failed:{}", Utc::now().timestamp_micros());
                notice.owed(name).write_down(pool).await?;
            }
        }
        Ok(())
    }

    /// Slack takes posts again, the account sends, the balance is filled.
    async fn ends(&self, news: News) -> TestResult {
        let (end, id) = match news {
            News::Connection(id) => (
                r#"UPDATE "WorkspaceProjectAuthToken" SET "brokenSince" = NULL WHERE "_id" = $1"#,
                id,
            ),
            News::Account(id) => (
                r#"UPDATE "ProjectCallSMSConfig" SET "sendingHealth" = '{}' WHERE "_id" = $1"#,
                id,
            ),
            News::Balance => (
                r#"UPDATE "Project" SET "smsOrCallCurrentBalanceInUSDCents" = 5000
                   WHERE "_id" = $1"#,
                self.project,
            ),
        };
        sqlx::query(end).bind(id).execute(&self.deps.pool).await?;
        Ok(())
    }

    /// Runs the job of `news`. Whether somebody is still to be told.
    async fn tell(&self, news: News) -> Result<bool, Box<dyn std::error::Error>> {
        let (_, failed) = run_waiting_jobs(&self.deps, news.job()).await?;
        Ok(!failed.is_empty())
    }

    /// Who was told of `news`, and nobody of anything else.
    fn told(&self, news: News) -> Vec<String> {
        let taken = self.mail.taken();
        let (mut told, about): (Vec<String>, Vec<String>) = taken.into_iter().unzip();
        assert!(about.iter().all(|it| it == news.subject()), "{about:?}");
        told.sort_unstable();
        told
    }

    /// The mail server is away until the news is over: nobody is told. The next time it takes
    /// the email to Ada first, and later the one to Ben: each has it once.
    async fn both_are_told_once_they_can_be(&self, news: News) -> TestResult {
        self.happens(news).await?;
        self.mail.refuse(2);
        assert!(self.tell(news).await?, "{news:?}");
        self.ends(news).await?;
        assert!(!self.tell(news).await?, "{news:?}");
        assert!(self.told(news).is_empty(), "{news:?}");

        self.happens(news).await?;
        self.mail.refuse_address(BEN);
        assert!(self.tell(news).await?, "{news:?}");
        assert_eq!(self.told(news), [ADA], "{news:?}");
        self.mail.take_every_address();
        for _ in 0..2 {
            assert!(!self.tell(news).await?, "{news:?}");
            assert_eq!(self.told(news), [ADA, BEN], "{news:?}");
        }
        Ok(())
    }

    /// Each email says this.
    fn emails_say(&self, words: &[&str]) {
        for body in self.mail.bodies() {
            for words in words {
                assert!(body.contains(words), "{words}: {body}");
            }
        }
    }
}

#[tokio::test]
async fn the_owners_are_told_that_a_workspace_takes_no_posts_once_they_can_be() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::new(&pool).await?;
    let connection = json!({
        "workspaceType": "Slack", "authToken": "made-up-for-a-test",
        "workspaceProjectId": "T0ACME", "miscData": {},
    });
    let connection = seed(&pool, acme.project, "WorkspaceProjectAuthToken", connection).await?;
    let news = News::Connection(connection);
    acme.both_are_told_once_they_can_be(news).await?;
    let dashboard = "https://oneuptime.example.com/dashboard";
    let settings = format!("{dashboard}/{}/settings/slack-integration", acme.project);
    acme.emails_say(&["Slack said: token_revoked", &settings]);

    // The next post that it refuses is no news.
    acme.happens(news).await?;
    assert!(!acme.tell(news).await?);
    assert_eq!(acme.told(news).len(), 2);
    Ok(())
}

#[tokio::test]
async fn the_owners_are_told_that_an_account_sends_nothing_once_they_can_be() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::new(&pool).await?;
    let account = json!({ "name": "Pages", "usedFor": "Calls and SMS" });
    let account = seed(&pool, acme.project, "ProjectCallSMSConfig", account).await?;
    let news = News::Account(account);
    let is_told = || {
        sqlx::query_scalar::<_, Option<bool>>(
            r#"SELECT "failingNoticeSentToOwners" FROM "ProjectCallSMSConfig" WHERE "_id" = $1"#,
        )
        .bind(account)
        .fetch_one(&pool)
    };
    acme.happens(news).await?;
    acme.mail.refuse(2);
    assert!(acme.tell(news).await?);
    assert_ne!(is_told().await?, Some(true), "nobody has it yet");
    acme.ends(news).await?;
    assert!(!acme.tell(news).await?);

    acme.both_are_told_once_they_can_be(news).await?;
    assert_eq!(is_told().await?, Some(true));
    acme.emails_say(&["Authenticate (Twilio error 20003)"]);
    Ok(())
}

/// They hear of recharges that failed once a day at most. A notice that nobody has does not keep
/// the next one from them.
#[tokio::test]
async fn the_owners_are_told_that_a_recharge_failed_once_they_can_be() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::new(&pool).await?;
    let news = News::Balance;
    acme.both_are_told_once_they_can_be(news).await?;
    acme.emails_say(&["Please add a payment method."]);
    let is_told: bool = sqlx::query_scalar(
        r#"SELECT "failedCallAndSMSBalanceChargeNotificationSentToOwners" FROM "Project"
           WHERE "_id" = $1"#,
    )
    .bind(acme.project)
    .fetch_one(&pool)
    .await?;
    assert!(is_told);

    acme.happens(news).await?;
    assert!(!acme.tell(news).await?);
    assert_eq!(acme.told(news).len(), 2);
    Ok(())
}
