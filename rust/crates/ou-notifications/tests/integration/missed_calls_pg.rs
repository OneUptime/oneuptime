//! A call to an incoming call policy that reaches nobody, over PostgreSQL: Twilio's webhooks end
//! it, and the job queued with its end tells the policy's owners (#17104). The job runs here as
//! the worker runs it.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use ou_cache::LocalCacheBackend;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::missed_calls::TELL_OWNERS_OF_MISSED_CALL_JOB;
use ou_notifications::provider_webhooks::compute_twilio_signature;
use ou_notifications::router::NotificationRouterState;
use ou_testkit::TestPgDatabase;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::{register_executors, ExecutorDeps, WorkerRuntime};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::router_support::{router, send, BoxError, PostOffice, TestResult};

const PUBLIC_BASE: &str = "https://oneuptime.test";
const AUTH_TOKEN: &str = "missed-calls-token";
const HOTLINE: &str = "+14155550102";
const CALLER: &str = "+14155550999";
const ALICE: &str = "+14155551001";
/// Gives the logs of earlier calls their duration.
const EARLIER_CALLS: &str =
    include_str!("../../../ou-db-pg/migrations/1809358490000-WriteHowLongCallsLasted.sql");

/// Runs the job `payload` names as the worker does, and answers how many it told or ended.
pub async fn run_by_worker(
    worker: &ExecutorDeps,
    queue: &str,
    payload: Value,
) -> Result<u64, BoxError> {
    let (_, mut registry) = WorkerRuntime::default_in_memory_executors();
    register_executors(&mut registry, worker);
    let spec = *registry
        .extra_jobs()
        .iter()
        .find(|spec| payload["jobName"] == spec.name)
        .ok_or("the worker knows the job")?;
    assert_eq!(spec.queue.as_str(), queue);
    let ctx = WorkerJobContext::new(spec.name, spec.queue, payload, JobDeadline::none());
    Ok(registry
        .resolve(spec)
        .execute(spec, &ctx)
        .await?
        .records_processed)
}

/// Acme's Support Hotline: a policy with a Twilio number, whose one rule rings Alice.
struct Hotline {
    _db: TestPgDatabase,
    pool: PgPool,
    app: Router,
    worker: ExecutorDeps,
    post: Arc<PostOffice>,
    project: Uuid,
    policy: Uuid,
}

impl Hotline {
    /// `None` where the tests have no database.
    async fn open() -> Result<Option<Self>, BoxError> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let post = Arc::new(PostOffice::default());
        let mail = post.mail_service(&service, PUBLIC_BASE);
        let state = NotificationRouterState {
            twilio_public_base_url: PUBLIC_BASE.to_owned(),
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), Arc::clone(&service), None);
        let cache = Arc::new(LocalCacheBackend::new(1_000));
        let hotline = Self {
            _db: db,
            app: router(state),
            worker: ExecutorDeps::new(pool.clone(), service, cache).with_mail_service(mail),
            pool,
            post,
            project: Uuid::new_v4(),
            policy: Uuid::new_v4(),
        };
        let project = hotline.project;
        hotline
            .write(
                "Project",
                json!({ "_id": project, "name": "Acme", "slug": "acme" }),
            )
            .await?;
        let config = hotline
            .write(
                "ProjectCallSMSConfig",
                json!({
                    "projectId": project,
                    "name": "Twilio",
                    "slug": "twilio",
                    "providerType": "Twilio",
                    "twilioAccountSID": "AC1",
                    "twilioAuthToken": AUTH_TOKEN,
                    "twilioPrimaryPhoneNumber": HOTLINE,
                }),
            )
            .await?;
        hotline
            .write(
                "IncomingCallPolicy",
                json!({
                    "_id": hotline.policy,
                    "projectId": project,
                    "name": "Support Hotline",
                    "slug": "support-hotline",
                    "projectCallSMSConfigId": config,
                    "routingPhoneNumber": HOTLINE,
                    "isEnabled": true,
                    "repeatPolicyIfNoOneAnswers": false,
                }),
            )
            .await?;
        let alice = hotline.person("Alice Martin", None).await?;
        hotline
            .write(
                "UserIncomingCallNumber",
                json!({
                    "projectId": project,
                    "userId": alice,
                    "phone": ALICE,
                    "isVerified": true,
                    "verificationCode": "123456",
                }),
            )
            .await?;
        hotline
            .write(
                "IncomingCallPolicyEscalationRule",
                json!({
                    "projectId": project,
                    "incomingCallPolicyId": hotline.policy,
                    "order": 1,
                    "escalateAfterSeconds": 20,
                    "userId": alice,
                }),
            )
            .await?;
        Ok(Some(hotline))
    }

    /// Writes a row with an id of its own, unless it names one, and answers the id.
    async fn write(&self, table: &str, columns: Value) -> Result<Uuid, BoxError> {
        let mut row = json!({ "_id": Uuid::new_v4(), "version": 1 });
        for (column, value) in columns.as_object().ok_or("a row is an object")? {
            row[column] = value.clone();
        }
        let names: Vec<String> = row
            .as_object()
            .ok_or("a row is an object")?
            .keys()
            .map(|column| format!(r#""{column}""#))
            .collect();
        let names = names.join(", ");
        let insert = format!(
            r#"INSERT INTO "{table}" ({names})
               SELECT {names} FROM jsonb_populate_record(NULL::"{table}", $1) RETURNING "_id""#
        );
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(insert))
            .bind(row)
            .fetch_one(&self.pool)
            .await?)
    }

    /// Somebody of the project with a verified address, in a team of their own that gives them
    /// `permission`.
    async fn person(&self, name: &str, permission: Option<&str>) -> Result<Uuid, BoxError> {
        let slug = name.to_lowercase().replace(' ', ".");
        let email = format!("{slug}@example.com");
        let project = self.project;
        let user = self
            .write(
                "User",
                json!({ "name": name, "email": email, "slug": slug }),
            )
            .await?;
        self.write(
            "UserEmail",
            json!({
                "projectId": project,
                "userId": user,
                "email": email,
                "isVerified": true,
                "verificationCode": "123456",
            }),
        )
        .await?;
        let team = self
            .write(
                "Team",
                json!({ "projectId": project, "name": name, "slug": slug }),
            )
            .await?;
        self.write(
            "TeamMember",
            json!({
                "projectId": project,
                "teamId": team,
                "userId": user,
                "hasAcceptedInvitation": true,
            }),
        )
        .await?;
        if let Some(permission) = permission {
            self.write(
                "TeamPermission",
                json!({ "projectId": project, "teamId": team, "permission": permission }),
            )
            .await?;
        }
        Ok(user)
    }

    /// Makes somebody the policy's owner.
    async fn owner(&self, name: &str) -> Result<Uuid, BoxError> {
        let user = self.person(name, None).await?;
        self.write(
            "IncomingCallPolicyOwnerUser",
            json!({
                "projectId": self.project,
                "incomingCallPolicyId": self.policy,
                "userId": user,
            }),
        )
        .await?;
        Ok(user)
    }

    async fn run(&self, statement: &'static str) -> TestResult {
        sqlx::query(statement).execute(&self.pool).await?;
        Ok(())
    }

    /// Posts a webhook of Twilio's, and answers what the caller hears.
    async fn twilio(&self, path: &str, fields: &[(&str, &str)]) -> Result<String, BoxError> {
        let signed: BTreeMap<String, Vec<String>> = fields
            .iter()
            .map(|(name, value)| ((*name).to_owned(), vec![(*value).to_owned()]))
            .collect();
        let signature =
            compute_twilio_signature(AUTH_TOKEN, &format!("{PUBLIC_BASE}{path}"), &signed);
        let form = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(fields)
            .finish();
        let request = Request::builder()
            .method("POST")
            .uri(path)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header("x-twilio-signature", signature)
            .body(Body::from(form))?;
        let reply = send(&self.app, request).await?;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        Ok(reply.text())
    }

    /// Somebody calls the hotline. Answers the call's log, and what they hear.
    async fn call(&self) -> Result<(Uuid, String), BoxError> {
        let call = Uuid::new_v4().simple().to_string();
        let fields = [
            ("To", HOTLINE),
            ("From", CALLER),
            ("CallSid", call.as_str()),
            ("CallStatus", "ringing"),
        ];
        let heard = self.twilio("/incoming-call/voice", &fields).await?;
        let log: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "IncomingCallLog" WHERE "callProviderCallId" = $1"#,
        )
        .bind(&call)
        .fetch_one(&self.pool)
        .await?;
        Ok((log, heard))
    }

    /// Twilio reports how ringing Alice ended, and how the call itself stands.
    async fn rang(&self, log: Uuid, ended: &str, call: &str) -> Result<String, BoxError> {
        let attempt: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "IncomingCallLogItem" WHERE "incomingCallLogId" = $1"#,
        )
        .bind(log)
        .fetch_one(&self.pool)
        .await?;
        let path = format!("/incoming-call/dial-status/{log}/{attempt}");
        self.twilio(&path, &[("DialCallStatus", ended), ("CallStatus", call)])
            .await
    }

    /// The jobs queued to tell of the call, each with its queue.
    async fn jobs(&self, log: Uuid) -> Result<Vec<(String, Value)>, BoxError> {
        Ok(sqlx::query_as(
            r#"SELECT "queue", "payload" FROM "ou_jobs"
               WHERE "payload" ->> 'jobName' = $1 AND "payload" #>> '{data,incomingCallLogId}' = $2"#,
        )
        .bind(TELL_OWNERS_OF_MISSED_CALL_JOB)
        .bind(log.to_string())
        .fetch_all(&self.pool)
        .await?)
    }

    /// Runs the job queued to tell of the call, and answers how many it told.
    async fn tell(&self, log: Uuid) -> Result<u64, BoxError> {
        let jobs = self.jobs(log).await?;
        let [(queue, payload)] = jobs.as_slice() else {
            return Err(format!("one job tells of the call: {jobs:?}").into());
        };
        run_by_worker(&self.worker, queue, payload.clone()).await
    }

    /// The one email that left since this was last asked: whom it went to, its subject and its
    /// text.
    fn email(&self) -> Result<(String, String, String), BoxError> {
        let mut posted = self.post.take();
        match (posted.pop(), posted.len()) {
            (Some(one), 0) => Ok((one.email.to, one.email.subject, one.email.html)),
            (last, before) => Err(format!("one email: {last:?} after {before} others").into()),
        }
    }
}

#[tokio::test]
async fn the_owner_hears_of_each_call_that_reached_nobody_once() -> TestResult {
    let hotline = ou_testkit::or_skip!(Hotline::open().await?);
    hotline.owner("Olga Reyes").await?;

    let (unanswered, _) = hotline.call().await?;
    hotline.rang(unanswered, "no-answer", "in-progress").await?;
    let (given_up, _) = hotline.call().await?;
    hotline.rang(given_up, "no-answer", "completed").await?;
    let (answered, _) = hotline.call().await?;
    assert!(hotline.jobs(answered).await?.is_empty(), "Alice is rung");
    hotline.rang(answered, "completed", "completed").await?;
    hotline
        .run(r#"UPDATE "UserIncomingCallNumber" SET "isVerified" = FALSE"#)
        .await?;
    let (nobody_to_ring, _) = hotline.call().await?;
    hotline
        .run(r#"UPDATE "IncomingCallPolicy" SET "isEnabled" = FALSE"#)
        .await?;
    let (switched_off, _) = hotline.call().await?;

    for (log, status, message, words) in [
        (
            unanswered,
            "NoAnswer",
            None,
            [
                "Nobody answered. OneUptime went through the escalation rules",
                "1. Alice Martin",
                "Rule 1 · +14155551001 · No answer after ",
            ],
        ),
        (
            given_up,
            "CallerHungUp",
            None,
            [
                "The caller hung up after waiting ",
                "1. Alice Martin",
                "Rule 1 · +14155551001 · Caller hung up after ",
            ],
        ),
        (
            nobody_to_ring,
            "Failed",
            Some("No on-call user available in any escalation rule"),
            [
                "Nobody was available",
                "Nobody was rung.",
                "a verified incoming call number",
            ],
        ),
        (
            switched_off,
            "Failed",
            Some("Policy is disabled"),
            [
                "Policy is disabled",
                "Nobody was rung because this incoming call policy is disabled.",
                "Number Called:",
            ],
        ),
    ] {
        let logged: (String, Option<String>) = sqlx::query_as(
            r#"SELECT "status", "statusMessage" FROM "IncomingCallLog" WHERE "_id" = $1"#,
        )
        .bind(log)
        .fetch_one(&hotline.pool)
        .await?;
        assert_eq!(logged, (status.to_owned(), message.map(str::to_owned)));

        assert_eq!(hotline.tell(log).await?, 1, "{status} {message:?}");
        let (to, subject, html) = hotline.email()?;
        assert_eq!(to, "olga.reyes@example.com");
        assert_eq!(subject, "Missed call from +14155550999 to Support Hotline");
        let page = format!(
            "/dashboard/{}/on-call-duty/incoming-call-policies/{}/logs/{log}",
            hotline.project, hotline.policy
        );
        for words in words.into_iter().chain([
            page.as_str(),
            CALLER,
            HOTLINE,
            "you are the owner of this resource",
        ]) {
            assert!(html.contains(words), "{words}\n{html}");
        }

        assert_eq!(hotline.tell(log).await?, 0, "a job that runs twice");
        assert!(hotline.post.take().is_empty());
    }
    assert!(hotline.jobs(answered).await?.is_empty(), "Alice answered");
    Ok(())
}

#[tokio::test]
async fn an_owner_who_switched_it_off_gets_nothing_and_without_one_the_projects_owners_are_told(
) -> TestResult {
    let hotline = ou_testkit::or_skip!(Hotline::open().await?);
    let owner = hotline.owner("Olga Reyes").await?;
    hotline.person("Priya Shah", Some("ProjectOwner")).await?;
    hotline
        .write(
            "UserNotificationSetting",
            json!({
                "projectId": hotline.project,
                "userId": owner,
                "eventType":
                    "Send missed call notification when I am the owner of the incoming call policy",
                "alertByEmail": false,
            }),
        )
        .await?;
    let (log, _) = hotline.call().await?;
    hotline.rang(log, "busy", "in-progress").await?;
    assert_eq!(hotline.tell(log).await?, 0);
    assert!(hotline.post.take().is_empty());

    hotline
        .run(r#"DELETE FROM "IncomingCallPolicyOwnerUser""#)
        .await?;
    let (log, _) = hotline.call().await?;
    hotline.rang(log, "busy", "in-progress").await?;
    assert_eq!(hotline.tell(log).await?, 1);
    let (to, _, html) = hotline.email()?;
    assert_eq!(to, "priya.shah@example.com");
    assert!(html.contains("Rule 1 · +14155551001 · Line busy"), "{html}");
    assert!(
        html.contains("no owners have been added to this resource"),
        "{html}"
    );
    Ok(())
}

#[tokio::test]
async fn an_owner_whose_email_was_refused_is_told_by_the_jobs_next_try() -> TestResult {
    let hotline = ou_testkit::or_skip!(Hotline::open().await?);
    hotline.owner("Olga Reyes").await?;
    let (log, _) = hotline.call().await?;
    hotline.rang(log, "no-answer", "in-progress").await?;

    hotline.post.refuse(Some("5.7.8 Authentication failed"));
    let failure = hotline.tell(log).await.err().ok_or("nobody was told")?;
    assert!(
        failure.to_string().contains("could not be told"),
        "{failure}"
    );
    hotline.post.refuse(None);
    assert_eq!(hotline.tell(log).await?, 1);
    assert_eq!(hotline.email()?.0, "olga.reyes@example.com");
    Ok(())
}

#[tokio::test]
async fn one_end_that_is_reported_twice_at_once_queues_one_job() -> TestResult {
    let hotline = ou_testkit::or_skip!(Hotline::open().await?);
    let (log, _) = hotline.call().await?;
    let (first, second) = tokio::join!(
        hotline.rang(log, "no-answer", "in-progress"),
        hotline.rang(log, "no-answer", "in-progress")
    );
    first?;
    second?;
    assert_eq!(hotline.jobs(log).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn twilio_greets_in_the_voice_that_was_chosen_and_in_the_policys_language() -> TestResult {
    let hotline = ou_testkit::or_skip!(Hotline::open().await?);
    let chosen = Some("Polly.Matthew-Neural");
    for (voice, language, say) in [
        (
            chosen,
            None,
            r#"<Say voice="Polly.Matthew-Neural" language="en-US">"#,
        ),
        (
            chosen,
            Some("de"),
            r#"<Say voice="Polly.Daniel-Neural" language="de-DE">"#,
        ),
        // No voice speaks Persian: the greeting is said in the chosen one.
        (
            chosen,
            Some("fa"),
            r#"<Say voice="Polly.Matthew-Neural" language="en-US">"#,
        ),
        (None, Some("de"), r#"<Say voice="alice">"#),
    ] {
        sqlx::query(r#"UPDATE "ProjectCallSMSConfig" SET "twilioCallVoice" = $1"#)
            .bind(voice)
            .execute(&hotline.pool)
            .await?;
        sqlx::query(r#"UPDATE "IncomingCallPolicy" SET "greetingLanguage" = $1"#)
            .bind(language)
            .execute(&hotline.pool)
            .await?;
        let (_, heard) = hotline.call().await?;
        assert!(heard.contains(say), "{voice:?} {language:?}: {heard}");
    }
    Ok(())
}

/// The log says how long a call lasted, from when it came in until it ended (#19277).
#[tokio::test]
async fn the_log_says_how_long_a_call_lasted() -> TestResult {
    let hotline = ou_testkit::or_skip!(Hotline::open().await?);
    let (answered, _) = hotline.call().await?;
    let (given_up, _) = hotline.call().await?;
    let (going_on, _) = hotline.call().await?;
    hotline
        .run(r#"UPDATE "IncomingCallLog" SET "startedAt" = "startedAt" - interval '75 seconds'"#)
        .await?;
    hotline.rang(answered, "completed", "completed").await?;
    hotline.rang(given_up, "no-answer", "completed").await?;

    // The second time as the logs of earlier calls, which said nothing of it.
    for earlier in [false, true] {
        if earlier {
            hotline
                .run(r#"UPDATE "IncomingCallLog" SET "callDurationInSeconds" = 0"#)
                .await?;
            hotline.run(EARLIER_CALLS).await?;
        }
        for (log, is_over) in [(answered, true), (given_up, true), (going_on, false)] {
            let (said, was): (i32, Option<i32>) = sqlx::query_as(
                r#"SELECT "callDurationInSeconds",
                          round(EXTRACT(EPOCH FROM "endedAt" - "startedAt"))::integer
                     FROM "IncomingCallLog" WHERE "_id" = $1"#,
            )
            .bind(log)
            .fetch_one(&hotline.pool)
            .await?;
            assert_eq!(was.is_some_and(|seconds| seconds >= 75), is_over, "{was:?}");
            assert_eq!(said, was.unwrap_or(0), "{earlier}");
        }
    }
    Ok(())
}
