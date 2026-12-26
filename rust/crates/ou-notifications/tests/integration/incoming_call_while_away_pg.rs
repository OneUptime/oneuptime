//! A call to an on-call number while the database does not answer, or that its provider asks about
//! twice, or that the SIP voice gateway tells of later (#17767), or whose caller hangs up while a
//! text is read to them (#18250), through the app's routes against a real PostgreSQL. Ann is rung
//! first and Ben after her; Olga owns the policy.

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use axum::Router;
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::missed_calls::{
    END_CALL_JOB, END_FORGOTTEN_CALLS_JOB, TELL_OWNERS_OF_MISSED_CALL_JOB,
};
use ou_notifications::router::NotificationRouterState;
use ou_sip_gateway::webhook::NOT_KNOWN;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::missed_calls_pg::run_by_worker;
use crate::provider_webhooks::{PostTo, Webhook, PUBLIC_BASE};
use crate::router_support::{router, BoxError, PostOffice, Reply};

type TestResult = Result<(), BoxError>;

const SECRET: &str = "the-hotline-s-own-secret";
const NUMBER: &str = "+14155550100";
const CALLER: &str = "+14155559999";
const ANN: &str = "+14155550101";
const BEN: &str = "+14155550102";
const OLGA: &str = "olga@example.com";
const NOBODY_ANSWERED: &str = "All engineers busy.";
const NOBODY_THERE: &str = "Nobody is on call.";
/// The provider whose calls reach OneUptime through its own gateway.
const GATEWAY: &str = "SipVoiceGateway";
const RULES: &str = "IncomingCallPolicyEscalationRule";
const VOICE: &str = "/incoming-call/voice";
const ENDED: &str = "/incoming-call/ended";

const HOTLINE: &str = r#"
    INSERT INTO "Project" ("_id", "version", "name", "slug")
    VALUES ('00000000-0000-4000-8000-000000000001', 1, 'Acme', 'acme');
    INSERT INTO "User" ("_id", "version", "name", "email", "slug") VALUES
        ('00000000-0000-4000-8000-00000000000a', 1, 'Ann', 'ann@example.com', 'ann'),
        ('00000000-0000-4000-8000-00000000000b', 1, 'Ben', 'ben@example.com', 'ben'),
        ('00000000-0000-4000-8000-00000000000c', 1, 'Olga', 'olga@example.com', 'olga');
    INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "isVerified", "verificationCode")
    VALUES (gen_random_uuid(), 1, '00000000-0000-4000-8000-000000000001', '00000000-0000-4000-8000-00000000000c', 'olga@example.com', TRUE, '123456');
    INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
    VALUES ('00000000-0000-4000-8000-000000000002', 1, '00000000-0000-4000-8000-000000000001', 'SRE', 'sre');
    INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
    SELECT gen_random_uuid(), 1, '00000000-0000-4000-8000-000000000001',
           '00000000-0000-4000-8000-000000000002', "_id", TRUE FROM "User";
    INSERT INTO "UserIncomingCallNumber" ("_id", "version", "projectId", "userId", "phone", "isVerified", "verificationCode") VALUES
        (gen_random_uuid(), 1, '00000000-0000-4000-8000-000000000001', '00000000-0000-4000-8000-00000000000a', '+14155550101', TRUE, '123456'),
        (gen_random_uuid(), 1, '00000000-0000-4000-8000-000000000001', '00000000-0000-4000-8000-00000000000b', '+14155550102', TRUE, '654321');
    INSERT INTO "ProjectCallSMSConfig" ("_id", "version", "projectId", "name", "slug", "providerType", "usedFor", "twilioAuthToken", "providerConfig", "providerSecrets")
    VALUES ('00000000-0000-4000-8000-000000000003', 1, '00000000-0000-4000-8000-000000000001', 'Provider', 'provider',
            '$provider', 'Calls and SMS', '$secret', '{}', '{"sharedSecret": "$secret", "authToken": "$secret", "signatureSecret": "$secret"}');
    INSERT INTO "IncomingCallPolicy" ("_id", "version", "projectId", "name", "slug", "isEnabled", "projectCallSMSConfigId", "routingPhoneNumber", "noAnswerMessage", "noOneAvailableMessage", "repeatPolicyIfNoOneAnswers")
    VALUES ('00000000-0000-4000-8000-000000000004', 1, '00000000-0000-4000-8000-000000000001', 'Hotline', 'hotline', TRUE,
            '00000000-0000-4000-8000-000000000003', '+14155550100', 'All engineers busy.', 'Nobody is on call.', FALSE);
    INSERT INTO "IncomingCallPolicyEscalationRule" ("_id", "version", "projectId", "incomingCallPolicyId", "order", "escalateAfterSeconds", "userId") VALUES
        (gen_random_uuid(), 1, '00000000-0000-4000-8000-000000000001', '00000000-0000-4000-8000-000000000004', 1, 15, '00000000-0000-4000-8000-00000000000a'),
        (gen_random_uuid(), 1, '00000000-0000-4000-8000-000000000001', '00000000-0000-4000-8000-000000000004', 2, 25, '00000000-0000-4000-8000-00000000000b');
    INSERT INTO "IncomingCallPolicyOwnerUser" ("_id", "version", "projectId", "incomingCallPolicyId", "userId")
    VALUES (gen_random_uuid(), 1, '00000000-0000-4000-8000-000000000001', '00000000-0000-4000-8000-000000000004', '00000000-0000-4000-8000-00000000000c');
"#;

struct Hotline {
    _database: ou_testkit::TestPgDatabase,
    pool: PgPool,
    app: Router,
    provider: &'static str,
    worker: ExecutorDeps,
    post: Arc<PostOffice>,
}

impl Hotline {
    async fn on(provider: &'static str) -> Result<Option<Self>, BoxError> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let hotline = HOTLINE
            .replace("$provider", provider)
            .replace("$secret", SECRET);
        run(&pool, hotline).await?;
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
        Ok(Some(Self {
            _database: database,
            app: router(state),
            provider,
            worker: ExecutorDeps::new(pool.clone(), service, cache).with_mail_service(mail),
            pool,
            post,
        }))
    }

    /// The provider asks what to do with the call `id`.
    async fn call(&self, id: &str) -> Result<Reply, BoxError> {
        Webhook::by(self.provider, SECRET, VOICE, &self.names(id))?
            .post_to(&self.app)
            .await
    }

    /// How the provider names the call `id`.
    fn names<'a>(&self, id: &'a str) -> [(&'static str, &'a str); 3] {
        let [number, caller] = [NUMBER, CALLER].map(|number| number.trim_start_matches('+'));
        match self.provider {
            GATEWAY => [("to", NUMBER), ("from", CALLER), ("callId", id)],
            "Plivo" => [("To", number), ("From", caller), ("CallUUID", id)],
            "Vonage" => [("to", number), ("from", caller), ("uuid", id)],
            _ => [("To", NUMBER), ("From", CALLER), ("CallSid", id)],
        }
    }

    /// The provider says on `path` that the call `id` is over.
    async fn is_over(&self, path: &str, id: &str) -> Result<Reply, BoxError> {
        let status = if self.provider == "Vonage" {
            "status"
        } else {
            "CallStatus"
        };
        let mut fields = self.names(id).to_vec();
        fields.push((status, "completed"));
        Webhook::by(self.provider, SECRET, path, &fields)?
            .post_to(&self.app)
            .await
    }

    /// Runs the jobs `name` that wait, and answers what each did.
    async fn run_jobs(&self, name: &str) -> Result<Vec<u64>, BoxError> {
        let jobs: Vec<(String, Value)> = sqlx::query_as(
            r#"DELETE FROM "ou_jobs" WHERE "payload" ->> 'jobName' = $1
               RETURNING "queue", "payload""#,
        )
        .bind(name)
        .fetch_all(&self.pool)
        .await?;
        let mut done = Vec::new();
        for (queue, payload) in jobs {
            done.push(run_by_worker(&self.worker, &queue, payload).await?);
        }
        Ok(done)
    }

    /// The provider says on `path` that nobody answered there.
    async fn no_answer(&self, path: &str) -> Result<Reply, BoxError> {
        let unanswered = if self.provider == GATEWAY {
            Webhook::with_json(self.provider, SECRET, path, &unanswered())?
        } else {
            let fields = [
                ("DialCallStatus", "no-answer"),
                ("CallStatus", "in-progress"),
            ];
            Webhook::by(self.provider, SECRET, path, &fields)?
        };
        unanswered.post_to(&self.app).await
    }

    /// The SIP voice gateway posts `body` to `path`.
    async fn tell(&self, path: &str, body: &Value) -> Result<Reply, BoxError> {
        Webhook::with_json(GATEWAY, SECRET, path, body)?
            .post_to(&self.app)
            .await
    }

    /// Takes `table` away in the moment the next attempt to reach somebody ends.
    async fn takes_away(&self, table: &str) -> TestResult {
        let sql = format!(
            r#"
            CREATE FUNCTION goes_away() RETURNS trigger LANGUAGE plpgsql AS $$
            BEGIN
                ALTER TABLE "{table}" RENAME TO "Away";
                RETURN NULL;
            END $$;
            CREATE TRIGGER goes_away AFTER UPDATE ON "IncomingCallLogItem"
                FOR EACH STATEMENT EXECUTE FUNCTION goes_away();
            "#
        );
        run(&self.pool, sql).await
    }

    async fn brings_back(&self, table: &str) -> TestResult {
        let sql =
            format!(r#"DROP FUNCTION goes_away CASCADE; ALTER TABLE "Away" RENAME TO "{table}";"#);
        run(&self.pool, sql).await
    }

    /// Nobody answers on `path`, and `table` is away for a second then.
    async fn no_answer_while_away(&self, path: &str, table: &str) -> Result<Reply, BoxError> {
        self.takes_away(table).await?;
        let comes_back = async {
            let is_away = r#"SELECT to_regclass('"Away"') IS NOT NULL"#;
            while !sqlx::query_scalar::<_, bool>(is_away)
                .fetch_one(&self.pool)
                .await?
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
            self.brings_back(table).await
        };
        let (reply, ()) = tokio::try_join!(self.no_answer(path), comes_back)?;
        Ok(reply)
    }

    async fn rows(&self, table: &str) -> Result<Vec<Value>, BoxError> {
        let sql = format!(r#"SELECT to_jsonb(row) FROM "{table}" row ORDER BY "createdAt""#);
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_all(&self.pool)
            .await?)
    }

    /// The status of each call there was.
    async fn calls(&self) -> Result<Vec<String>, BoxError> {
        let logs = self.rows("IncomingCallLog").await?;
        Ok(logs.iter().map(|log| text(log, "status")).collect())
    }

    /// Who was rung, and what came of it.
    async fn attempts(&self) -> Result<Vec<(String, String)>, BoxError> {
        let items = self.rows("IncomingCallLogItem").await?;
        let attempt = |item: &Value| (text(item, "userPhoneNumber"), text(item, "status"));
        Ok(items.iter().map(attempt).collect())
    }

    /// The notices the worker sends of the calls missed since this was last asked, each to Olga.
    async fn notices(&self) -> Result<Vec<String>, BoxError> {
        let told = self.run_jobs(TELL_OWNERS_OF_MISSED_CALL_JOB).await?;
        assert!(told.iter().all(|told| *told == 1), "{told:?}");
        let missed = told.len();
        let notices = self.post.take().into_iter().map(|posted| posted.email);
        let notices: Vec<String> = notices
            .inspect(|email| assert_eq!(email.to, OLGA))
            .map(|email| format!("{} {}", email.subject, email.html))
            .collect();
        assert_eq!(notices.len(), missed, "{notices:?}");
        Ok(notices)
    }
}

async fn run(pool: &PgPool, sql: String) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(pool)
        .await?;
    Ok(())
}

fn text(row: &Value, column: &str) -> String {
    row[column].as_str().unwrap_or_default().to_owned()
}

fn time(row: &Value, column: &str) -> Result<DateTime<Utc>, BoxError> {
    Ok(DateTime::parse_from_rfc3339(&text(row, column))?.to_utc())
}

fn attempt(person: &str, status: &str) -> (String, String) {
    (person.to_owned(), status.to_owned())
}

/// What the gateway says of a dialled call nobody answered.
fn unanswered() -> Value {
    json!({"callId": "a-call", "status": "no-answer", "duration": 0, "callerHungUp": false})
}

/// `body`, told later, with `field` as the time it speaks of.
fn later(mut body: Value, field: &str, time: DateTime<Utc>) -> Value {
    body[field] = json!(time.to_rfc3339_opts(SecondsFormat::Millis, true));
    body
}

/// Whose phone an answer rings, and the path its outcome is posted to.
fn rings(reply: &Reply) -> Result<(String, String), BoxError> {
    let words = reply.text();
    let part = |before: &str, after: char| {
        (words.split(before).nth(1))
            .and_then(|rest| rest.split(after).next())
            .unwrap_or_default()
            .to_owned()
    };
    let (person, url) = match reply.json() {
        Ok(steps) => (text(&steps[1], "to"), text(&steps[1], "statusCallbackUrl")),
        Err(_) => (part("<Number>", '<'), part("action=\"", '"')),
    };
    let path = url
        .strip_prefix(&format!("{PUBLIC_BASE}/notification"))
        .ok_or_else(|| format!("nobody is rung: {} {words}", reply.status))?;
    Ok((person, path.to_owned()))
}

#[tokio::test]
async fn a_read_that_fails_is_made_again_and_the_next_person_s_phone_rings() -> TestResult {
    for provider in ["Twilio", GATEWAY] {
        let Some(hotline) = Hotline::on(provider).await? else {
            return Ok(());
        };
        let (first, path) = rings(&hotline.call("a-call").await?)?;
        assert_eq!(first, ANN, "{provider}");

        let (next, path) = rings(&hotline.no_answer_while_away(&path, RULES).await?)?;
        assert_eq!(next, BEN, "{provider}");
        assert_eq!(hotline.calls().await?, ["Escalated"], "{provider}");
        assert!(hotline.notices().await?.is_empty(), "{provider}");

        // Now nobody is left. Olga hears of it, also when the end is written at the second try.
        let last = hotline
            .no_answer_while_away(&path, "IncomingCallLog")
            .await?;
        assert_eq!(last.status, StatusCode::OK, "{provider}: {}", last.text());
        assert!(last.text().contains(NOBODY_ANSWERED), "{}", last.text());
        assert_eq!(hotline.calls().await?, ["NoAnswer"], "{provider}");
        let notices = hotline.notices().await?;
        assert_eq!(notices.len(), 1, "{provider}: {notices:?}");
        assert!(notices[0].contains("Missed call from +14155559999 to Hotline"));
        assert_eq!(
            hotline.attempts().await?,
            [attempt(ANN, "NoAnswer"), attempt(BEN, "NoAnswer")],
            "{provider}"
        );
    }
    Ok(())
}

/// The database is away for longer than a caller can be kept waiting: that is an error, which the
/// gateway asks again after, and not the end of the call.
#[tokio::test]
async fn nobody_answered_is_not_said_while_somebody_may_be_left() -> TestResult {
    let Some(hotline) = Hotline::on(GATEWAY).await? else {
        return Ok(());
    };
    let (_, path) = rings(&hotline.call("a-call").await?)?;
    hotline.takes_away(RULES).await?;
    let failed = hotline.no_answer(&path).await?;
    assert_eq!(failed.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!failed.text().contains(NOBODY_ANSWERED));
    hotline.brings_back(RULES).await?;
    assert!(hotline.rows("IncomingCallLog").await?[0]["endedAt"].is_null());
    assert!(hotline.notices().await?.is_empty());

    let (next, _) = rings(&hotline.no_answer(&path).await?)?;
    assert_eq!(next, BEN);
    assert_eq!(
        hotline.attempts().await?,
        [attempt(ANN, "NoAnswer"), attempt(BEN, "Ringing")]
    );
    Ok(())
}

/// A provider that did not get the answer asks again. It gets the same one: nobody is rung in the
/// place of somebody else, and Olga hears once of each call.
#[tokio::test]
async fn asked_again_about_a_call_oneuptime_says_the_same() -> TestResult {
    for provider in ["Twilio", GATEWAY] {
        let Some(hotline) = Hotline::on(provider).await? else {
            return Ok(());
        };
        let first = rings(&hotline.call("a-call").await?)?;
        assert_eq!(rings(&hotline.call("a-call").await?)?, first, "{provider}");
        let next = rings(&hotline.no_answer(&first.1).await?)?;
        assert_eq!(next.0, BEN, "{provider}");
        assert_eq!(rings(&hotline.no_answer(&first.1).await?)?, next);
        for _ in 0..2 {
            let last = hotline.no_answer(&next.1).await?;
            assert!(last.text().contains(NOBODY_ANSWERED), "{}", last.text());
        }
        assert_eq!(
            hotline.attempts().await?,
            [attempt(ANN, "NoAnswer"), attempt(BEN, "NoAnswer")],
            "{provider}"
        );
        assert_eq!(hotline.notices().await?.len(), 1, "{provider}");

        // The same id a while later is another call: some switchboards count from one again.
        let ended = r#"UPDATE "IncomingCallLog" SET "endedAt" = NOW() - INTERVAL '10 minutes'"#;
        run(&hotline.pool, ended.to_owned()).await?;
        assert_eq!(rings(&hotline.call("a-call").await?)?.0, ANN, "{provider}");
        assert_eq!(hotline.calls().await?, ["NoAnswer", "Initiated"]);

        // A policy that rings nobody, and one that is off, say so twice.
        run(&hotline.pool, format!(r#"DELETE FROM "{RULES}""#)).await?;
        for _ in 0..2 {
            let nobody = hotline.call("nobody-there").await?;
            assert!(nobody.text().contains(NOBODY_THERE), "{}", nobody.text());
        }
        assert_eq!(hotline.notices().await?.len(), 1, "{provider}");
        let off = r#"UPDATE "IncomingCallPolicy" SET "isEnabled" = FALSE"#;
        run(&hotline.pool, off.to_owned()).await?;
        for _ in 0..2 {
            let off = hotline.call("switched-off").await?;
            assert!(off.text().contains("currently disabled"), "{}", off.text());
        }
        assert_eq!(hotline.notices().await?.len(), 1, "{provider}");
        let expected = ["NoAnswer", "Initiated", "Failed", "Failed"];
        assert_eq!(hotline.calls().await?, expected, "{provider}");
    }
    Ok(())
}

#[tokio::test]
async fn the_owners_hear_of_a_call_that_came_in_while_oneuptime_was_away() -> TestResult {
    let Some(hotline) = Hotline::on(GATEWAY).await? else {
        return Ok(());
    };
    let voice = "/incoming-call/voice";
    let came_in = |id: &str| json!({"to": NUMBER, "from": CALLER, "callId": id});
    let missed_at = Utc::now() - TimeDelta::minutes(40);
    let report = later(came_in("a-call"), "missedAt", missed_at);
    // Told twice, because the gateway did not hear that OneUptime knew.
    for told in [1, 0] {
        let reply = hotline.tell(voice, &report).await?;
        assert_eq!(reply.json()?, json!([{"action": "hangup"}]));
        let notices = hotline.notices().await?;
        assert_eq!(notices.len(), told, "{notices:?}");
        for notice in notices {
            assert!(notice.contains(CALLER), "{notice}");
            let why = "OneUptime could not be reached when the call came in.";
            assert!(notice.contains(why), "{notice}");
        }
    }
    let logs = hotline.rows("IncomingCallLog").await?;
    assert_eq!(logs.len(), 1, "{logs:?}");
    assert_eq!(logs[0]["status"], "Failed");
    assert_eq!(
        logs[0]["statusMessage"],
        "OneUptime could not be reached when the call came in."
    );
    for column in ["startedAt", "endedAt"] {
        let away = time(&logs[0], column)? - missed_at;
        assert!(away.abs() < TimeDelta::milliseconds(2), "{column}: {away}");
    }
    assert!(hotline.attempts().await?.is_empty());

    // OneUptime had chosen Ann, but its answer never reached the gateway.
    let (person, _) = rings(&hotline.call("half-heard").await?)?;
    assert_eq!(person, ANN);
    let report = later(came_in("half-heard"), "missedAt", Utc::now());
    hotline.tell(voice, &report).await?;
    assert_eq!(hotline.calls().await?, ["Failed", "Failed"]);
    assert_eq!(hotline.attempts().await?, [attempt(ANN, "Failed")]);
    assert_eq!(hotline.notices().await?.len(), 1);

    // A clock that is wrong is not believed.
    let tomorrow = Utc::now() + TimeDelta::days(1);
    let report = later(came_in("tomorrow"), "missedAt", tomorrow);
    hotline.tell(voice, &report).await?;
    let logs = hotline.rows("IncomingCallLog").await?;
    assert!(time(&logs[2], "startedAt")? <= Utc::now());
    Ok(())
}

#[tokio::test]
async fn the_owners_hear_of_a_call_nobody_could_be_found_for_while_oneuptime_was_away() -> TestResult
{
    let Some(hotline) = Hotline::on(GATEWAY).await? else {
        return Ok(());
    };
    let (_, path) = rings(&hotline.call("a-call").await?)?;
    let report = later(unanswered(), "missedAt", Utc::now());
    for told in [1, 0] {
        let reply = hotline.tell(&path, &report).await?;
        assert_eq!(reply.json()?, json!([{"action": "hangup"}]));
        let notices = hotline.notices().await?;
        assert_eq!(notices.len(), told, "{notices:?}");
        for notice in notices {
            let why = "OneUptime could not be reached when the next person was to be called.";
            assert!(notice.contains(why), "{notice}");
        }
    }
    let logs = hotline.rows("IncomingCallLog").await?;
    assert_eq!(logs[0]["status"], "Failed");
    assert_eq!(
        logs[0]["statusMessage"],
        "OneUptime could not be reached when the next person was to be called."
    );
    assert_eq!(hotline.attempts().await?, [attempt(ANN, "NoAnswer")]);

    // A call somebody answered, which ended ten minutes before OneUptime heard so.
    let (_, path) = rings(&hotline.call("answered").await?)?;
    let began = r#"UPDATE "IncomingCallLog" SET "startedAt" = NOW() - INTERVAL '1 hour' WHERE "endedAt" IS NULL"#;
    run(&hotline.pool, began.to_owned()).await?;
    let ended_at = Utc::now() - TimeDelta::minutes(10);
    let ended =
        json!({"callId": "answered", "status": "completed", "duration": 42, "callerHungUp": false});
    hotline
        .tell(&path, &later(ended, "endedAt", ended_at))
        .await?;
    let logs = hotline.rows("IncomingCallLog").await?;
    assert_eq!(logs[1]["status"], "Completed");
    let away = time(&logs[1], "endedAt")? - ended_at;
    assert!(away.abs() < TimeDelta::milliseconds(2), "{away}");
    assert!(hotline.notices().await?.is_empty());
    Ok(())
}

/// The gateway asks again after a 404, because a proxy answers so while OneUptime is away. It
/// knows OneUptime's own by these words.
#[tokio::test]
async fn the_gateway_knows_a_number_and_a_call_oneuptime_does_not_know() -> TestResult {
    let Some(hotline) = Hotline::on(GATEWAY).await? else {
        return Ok(());
    };
    let elsewhere = json!({"to": "+14155550199", "from": CALLER, "callId": "a-call"});
    let no_call = "/incoming-call/dial-status/00000000-0000-4000-8000-0000000000ff/00000000-0000-4000-8000-0000000000fe";
    for (path, body) in [("/incoming-call/voice", elsewhere), (no_call, unanswered())] {
        let reply = hotline.tell(path, &body).await?;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
        assert!(NOT_KNOWN.contains(&reply.text().as_str()), "{path}");
    }
    Ok(())
}

/// No phone rings while a text is read, so only the end of the call says that its caller hung up.
#[tokio::test]
async fn a_caller_who_hangs_up_while_a_text_is_read_is_missed() -> TestResult {
    for is_between_two_people in [false, true] {
        let Some(hotline) = Hotline::on("Twilio").await? else {
            return Ok(());
        };
        let (_, path) = rings(&hotline.call("a-call").await?)?;
        let mut attempts = vec![attempt(ANN, "CallerHungUp")];
        if is_between_two_people {
            assert_eq!(rings(&hotline.no_answer(&path).await?)?.0, BEN);
            attempts = vec![attempt(ANN, "NoAnswer"), attempt(BEN, "CallerHungUp")];
        }

        let forged = Webhook::by("Twilio", "another-secret", ENDED, &hotline.names("a-call"))?;
        let forged = forged.post_to(&hotline.app).await?;
        assert_eq!(forged.status, StatusCode::FORBIDDEN);
        assert!(hotline.run_jobs(END_CALL_JOB).await?.is_empty());

        let hung_up_at = Utc::now();
        for _ in 0..2 {
            let heard = hotline.is_over(ENDED, "a-call").await?;
            assert_eq!(heard.status, StatusCode::OK, "{}", heard.text());
        }
        // What became of a phone that rang may be told after it.
        assert!(hotline.rows("IncomingCallLog").await?[0]["endedAt"].is_null());
        let waits =
            r#"SELECT bool_and("available_at" > NOW() + INTERVAL '30 seconds') FROM "ou_jobs""#;
        let waits: Option<bool> = sqlx::query_scalar(waits).fetch_one(&hotline.pool).await?;
        assert_eq!(waits, Some(true));

        assert_eq!(hotline.run_jobs(END_CALL_JOB).await?, [1]);
        let logs = hotline.rows("IncomingCallLog").await?;
        assert_eq!(logs[0]["status"], "CallerHungUp");
        let after = time(&logs[0], "endedAt")? - hung_up_at;
        assert!(after.abs() < TimeDelta::seconds(5), "{after}");
        assert_eq!(hotline.attempts().await?, attempts);
        let notices = hotline.notices().await?;
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].contains("Caller hung up before anyone answered"));

        hotline.is_over(ENDED, "a-call").await?;
        assert_eq!(hotline.run_jobs(END_CALL_JOB).await?, [0]);
        assert!(hotline.notices().await?.is_empty());
    }
    Ok(())
}

/// What became of the phone that rang, and that the call is over, are told at once and in any
/// order.
#[tokio::test]
async fn whichever_report_comes_first_a_call_ends_once() -> TestResult {
    let Some(hotline) = Hotline::on("Twilio").await? else {
        return Ok(());
    };
    let mut ended = Vec::new();
    for (dialled, status, missed) in [
        ("completed", "Completed", 0),
        ("no-answer", "CallerHungUp", 1),
    ] {
        for is_first in [true, false] {
            let id = format!("{dialled}-{is_first}");
            let (_, path) = rings(&hotline.call(&id).await?)?;
            if is_first {
                hotline.is_over(ENDED, &id).await?;
            }
            let fields = [("DialCallStatus", dialled), ("CallStatus", "completed")];
            let outcome = Webhook::by("Twilio", SECRET, &path, &fields)?;
            outcome.post_to(&hotline.app).await?;
            if !is_first {
                hotline.is_over(ENDED, &id).await?;
            }
            assert_eq!(hotline.run_jobs(END_CALL_JOB).await?, [0], "{id}");
            ended.push(status.to_owned());
            assert_eq!(hotline.calls().await?, ended, "{id}");
            assert_eq!(hotline.notices().await?.len(), missed, "{id}");
        }
    }

    // Ann did answer, and only the end of the call could not be written.
    hotline.call("answered").await?;
    let answered = r#"UPDATE "IncomingCallLogItem" SET "isAnswered" = TRUE, "status" = 'Connected'
                      WHERE "status" = 'Ringing'"#;
    run(&hotline.pool, answered.to_owned()).await?;
    hotline.is_over(ENDED, "answered").await?;
    assert_eq!(hotline.run_jobs(END_CALL_JOB).await?, [1]);
    let logs = hotline.rows("IncomingCallLog").await?;
    assert_eq!(logs[4]["status"], "Completed");
    assert_eq!(
        logs[4]["answeredByUserId"],
        "00000000-0000-4000-8000-00000000000a"
    );
    assert!(hotline.notices().await?.is_empty());
    Ok(())
}

/// A number may be of before its provider was asked to tell the end of a call: Vonage and Plivo
/// say it where they ask what to do with one.
#[tokio::test]
async fn the_end_of_a_call_is_heard_where_calls_are_answered() -> TestResult {
    for provider in ["Vonage", "Plivo"] {
        let Some(hotline) = Hotline::on(provider).await? else {
            return Ok(());
        };
        let answer = hotline.call("a-call").await?;
        assert_eq!(
            answer.status,
            StatusCode::OK,
            "{provider}: {}",
            answer.text()
        );
        let heard = hotline.is_over(VOICE, "a-call").await?;
        assert_eq!(heard.status, StatusCode::OK, "{provider}: {}", heard.text());
        assert_eq!(hotline.run_jobs(END_CALL_JOB).await?, [1], "{provider}");
        assert_eq!(hotline.calls().await?, ["CallerHungUp"], "{provider}");
        assert_eq!(hotline.notices().await?.len(), 1, "{provider}");
    }
    Ok(())
}

/// Nobody tells the end of some calls. They end by themselves, and Olga hears of those that are
/// news.
#[tokio::test]
async fn a_call_nobody_tells_the_end_of_ends_by_itself() -> TestResult {
    let Some(hotline) = Hotline::on("Twilio").await? else {
        return Ok(());
    };
    for (id, ago) in [
        ("now", "4 hours"),
        ("before", "27 hours"),
        ("old", "90 days"),
    ] {
        hotline.call(id).await?;
        let sql = format!(
            r#"UPDATE "IncomingCallLog" SET "startedAt" = "startedAt" - INTERVAL '{ago}',
                   "updatedAt" = "updatedAt" - INTERVAL '{ago}'
               WHERE "callProviderCallId" = '{id}'"#
        );
        run(&hotline.pool, sql).await?;
    }
    let job = json!({ "jobName": END_FORGOTTEN_CALLS_JOB });
    for ended in [2, 0] {
        let done = run_by_worker(&hotline.worker, "Worker", job.clone()).await?;
        assert_eq!(done, ended);
    }
    let logs = hotline.rows("IncomingCallLog").await?;
    assert!(logs[0]["endedAt"].is_null());
    for log in &logs[1..] {
        assert_eq!(log["status"], "CallerHungUp");
        assert_eq!(log["statusMessage"], "OneUptime was not told how this call ended. Most likely the caller hung up while a message was read to them.");
        let lasted = time(log, "endedAt")? - time(log, "startedAt")?;
        assert!(lasted < TimeDelta::minutes(1), "{lasted}");
    }
    let notices = hotline.notices().await?;
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("OneUptime was not told how this call ended."));
    // Nobody knows how long the caller waited.
    assert!(!notices[0].contains("seconds"), "{notices:?}");
    Ok(())
}
