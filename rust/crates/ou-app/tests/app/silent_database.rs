//! The whole server when PostgreSQL's machine is gone without closing its connections (#17633):
//! a node that lost its power, a cloud that failed over, a firewall that forgot them.
//!
//! A relay between the two falls silent while statements wait for their answer, and passes new
//! connections as before. Within a minute requests are answered, an incident pages, the
//! scheduled jobs run, and an escalation moves on, and nobody is paged twice.

use crate::support::{
    compose, image, mounted, on_a_stack_of_its_own, post_json, signed_in_owner, Services,
    TestResult,
};
use axum::http::StatusCode;
use axum::Router;
use ou_testkit::SilentRelay;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::Instant;
use uuid::Uuid;

/// The most connections of the server's pool here.
const CONNECTIONS: i64 = 8;

/// How soon everything works again.
const SOON: Duration = Duration::from_secs(60);

/// The scheduled job that pages the next level of an incident nobody acknowledged.
const NEXT_LEVELS: &str = "OnCallDutyPolicyExecutionLog:ExecutePendingExecutions";

/// What `ask` answers, asked again until it is something.
async fn once<T, F: Future<Output = TestResult<Option<T>>>>(
    what: &str,
    mut ask: impl FnMut() -> F,
) -> TestResult<T> {
    let deadline = Instant::now() + SOON;
    loop {
        if let Some(answer) = ask().await? {
            return Ok(answer);
        }
        if Instant::now() > deadline {
            return Err(format!("{what} did not happen within {} s", SOON.as_secs()).into());
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Whom the mail server took an email for, one for each email.
type Mail = Arc<Mutex<Vec<String>>>;

/// A mail server that takes everything. Its port, and what it took.
async fn mail_server() -> TestResult<(u16, Mail)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let mail = Mail::default();
    let taken = Arc::clone(&mail);
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            tokio::spawn(take_mail(client, Arc::clone(&taken)));
        }
    });
    Ok((port, mail))
}

async fn take_mail(client: TcpStream, mail: Mail) -> TestResult {
    let (commands, mut answers) = client.into_split();
    let mut commands = BufReader::new(commands).lines();
    let mut is_message = false;
    let mut person = String::new();
    answers.write_all(b"220 mail.example.com\r\n").await?;
    while let Some(line) = commands.next_line().await? {
        if is_message && line != "." {
            continue;
        }
        let answer = match line.split([' ', ':']).next().unwrap_or_default() {
            "." => {
                is_message = false;
                mail.lock().push(std::mem::take(&mut person));
                "250 Taken"
            }
            "DATA" => {
                is_message = true;
                "354 Go on"
            }
            "RCPT" => {
                person = line
                    .split(['<', '@'])
                    .nth(1)
                    .unwrap_or_default()
                    .to_string();
                "250 OK"
            }
            _ => "250 OK",
        };
        answers
            .write_all(format!("{answer}\r\n").as_bytes())
            .await?;
    }
    Ok(())
}

/// The server, its database, and what is between them.
struct World {
    router: Router,
    relay: SilentRelay,
    /// Not over the relay.
    db: PgPool,
    cookie: String,
    project: Uuid,
    severity: Uuid,
    policy: Uuid,
}

impl World {
    async fn ask(&self, path: &str, body: &Value) -> TestResult<Option<Value>> {
        ask(&self.router, &self.cookie, self.project, path, body).await
    }

    /// PostgreSQL's machine is gone while `waiting` of the server's connections wait for an
    /// answer, among them those of the workers' loops.
    async fn lose_postgres(&self, waiting: i64) -> TestResult {
        let mut held = self.db.begin().await?;
        sqlx::raw_sql(r#"LOCK TABLE "Incident", "ou_jobs" IN ACCESS EXCLUSIVE MODE"#)
            .execute(&mut *held)
            .await?;
        let requests: Vec<_> = (0..waiting)
            .map(|_| {
                let (router, cookie) = (self.router.clone(), self.cookie.clone());
                let project = self.project;
                tokio::spawn(async move { incidents(&router, &cookie, project).await.is_ok() })
            })
            .collect();
        once("as many waiting statements", || async {
            let now: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity
                 WHERE datname = current_database() AND wait_event_type = 'Lock'",
            )
            .fetch_one(&self.db)
            .await?;
            Ok((now >= waiting).then_some(()))
        })
        .await?;
        self.relay.fall_silent();
        held.rollback().await?;
        for request in requests {
            // Answered, if only that it could not be done.
            tokio::time::timeout(SOON, request).await??;
        }
        Ok(())
    }

    /// Requests are answered, an incident pages Ada, and then Bob, nobody else and nobody twice.
    async fn everything_works(&self) -> TestResult {
        once("an answered request", || {
            incidents(&self.router, &self.cookie, self.project)
        })
        .await?;
        let incident = json!({ "data": {
            "title": "Checkout down",
            "incidentSeverityId": self.severity,
            "onCallDutyPolicies": [{ "_id": self.policy }],
        }});
        let opened = self.ask("/api/incident", &incident).await?;
        let id = opened
            .as_ref()
            .and_then(|record| record["_id"].as_str())
            .ok_or("the incident was not opened")?;
        let incident = Uuid::parse_str(id)?;
        once("the page of Ada", || self.paged_are(incident, &["Ada"])).await?;

        // The six minutes until Bob's turn are skipped.
        sqlx::query(
            r#"UPDATE "OnCallDutyPolicyExecutionLog"
               SET "lastEscalationRuleExecutedAt" = now() - INTERVAL '6 minutes'
               WHERE "triggeredByIncidentId" = $1"#,
        )
        .bind(incident)
        .execute(&self.db)
        .await?;
        once("the page of Bob", || async {
            self.next_levels_are_due().await?;
            self.paged_are(incident, &["Ada", "Bob"]).await
        })
        .await?;

        // The scheduler goes on.
        self.next_levels_are_due().await?;
        once("the next run of a scheduled job", || async {
            let queued: bool = sqlx::query_scalar(
                r#"SELECT EXISTS (SELECT 1 FROM "ou_jobs"
                   WHERE "payload"->>'jobName' = $1 AND "status" = 'queued' AND "available_at" > now())"#,
            )
            .bind(NEXT_LEVELS)
            .fetch_one(&self.db)
            .await?;
            Ok(queued.then_some(()))
        })
        .await?;
        let paged = self.paged(incident).await?;
        assert_eq!(paged, ["Ada", "Bob"], "nobody is paged twice");
        Ok(())
    }

    /// The minute until the job's next run is over.
    async fn next_levels_are_due(&self) -> TestResult {
        sqlx::query(
            r#"UPDATE "ou_jobs" SET "available_at" = now()
               WHERE "payload"->>'jobName' = $1 AND "status" = 'queued'"#,
        )
        .bind(NEXT_LEVELS)
        .execute(&self.db)
        .await?;
        Ok(())
    }

    /// Who was paged about the incident, in that order.
    async fn paged(&self, incident: Uuid) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT person."name" FROM "UserOnCallLogTimeline" sent
               JOIN "User" person ON person."_id" = sent."userId"
               WHERE sent."triggeredByIncidentId" = $1 AND sent."status" = 'Sent'
               ORDER BY sent."createdAt""#,
        )
        .bind(incident)
        .fetch_all(&self.db)
        .await?)
    }

    async fn paged_are(&self, incident: Uuid, people: &[&str]) -> TestResult<Option<()>> {
        Ok((self.paged(incident).await? == people).then_some(()))
    }
}

/// `POST path` as the project's owner: the answer, `None` when it is an error of the server.
async fn ask(
    router: &Router,
    cookie: &str,
    project: Uuid,
    path: &str,
    body: &Value,
) -> TestResult<Option<Value>> {
    let project = project.to_string();
    let as_owner = [("cookie", cookie), ("tenantid", project.as_str())];
    let answer = post_json(router, path, body, &as_owner).await?;
    if answer.status.is_server_error() {
        return Ok(None);
    }
    assert_eq!(answer.status, StatusCode::OK, "{path}: {}", answer.body);
    Ok(Some(answer.json()?))
}

/// The project's incidents, as the Dashboard lists them.
async fn incidents(router: &Router, cookie: &str, project: Uuid) -> TestResult<Option<Value>> {
    let list = json!({ "query": {}, "select": { "title": true }, "sort": {} });
    let path = "/api/incident/get-list?skip=0&limit=10";
    ask(router, cookie, project, path, &list).await
}

/// The project's states and severity, and a policy that pages Ada, and Bob five minutes later.
/// The severity and the policy.
async fn seed(db: &PgPool, project: Uuid) -> TestResult<(Uuid, Uuid)> {
    let [severity, policy, team] = [(); 3].map(|()| Uuid::new_v4());
    let mut sql = format!(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ('{severity}', 1, '{project}', 'Critical', 'critical', '#dc2626', 1);
           INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{policy}', 1, '{project}', 'Payments', 'payments');
           INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{team}', 1, '{project}', 'SRE', 'sre');"#
    );
    for (order, state) in (1..).zip(["Created", "Acknowledged", "Resolved"]) {
        sql.push_str(&format!(
            r#"INSERT INTO "IncidentState" ("version", "projectId", "name", "slug", "color", "order",
                   "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES (1, '{project}', '{state}', '{state}', '#dc2626', {order},
                   {order} = 1, {order} = 2, {order} = 3);"#
        ));
    }
    for (order, person) in (1..).zip(["Ada", "Bob"]) {
        let [user, email, level] = [(); 3].map(|()| Uuid::new_v4());
        sql.push_str(&format!(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
               VALUES ('{user}', 1, '{person}', '{person}@example.com', '{person}');
               INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES (1, '{project}', '{team}', '{user}', true);
               INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "verificationCode", "isVerified")
               VALUES ('{email}', 1, '{project}', '{user}', '{person}@oncall.example.com', '123456', true);
               INSERT INTO "UserNotificationRule" ("version", "projectId", "userId", "ruleType",
                   "incidentSeverityId", "userEmailId", "notifyAfterMinutes", "isOptOut")
               VALUES (1, '{project}', '{user}', 'When incident on-call policy is executed',
                   '{severity}', '{email}', 0, false);
               INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId",
                   "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes")
               VALUES ('{level}', 1, '{project}', '{policy}', 'Level {order}', {order}, 5);
               INSERT INTO "OnCallDutyPolicyEscalationRuleUser" ("version", "projectId",
                   "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId")
               VALUES (1, '{project}', '{policy}', '{level}', '{user}');"#
        ));
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(db).await?;
    Ok((severity, policy))
}

#[test]
fn everything_works_again_within_a_minute_after_postgres_fell_silent() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let relay = SilentRelay::start(services.db.url()).await?;
        let database_port = url::Url::parse(relay.url())?
            .port()
            .unwrap_or_default()
            .to_string();
        let (mail_port, mail) = mail_server().await?;
        let env = services.env(&[
            ("DATABASE_HOST", "127.0.0.1"),
            ("DATABASE_PORT", &database_port),
            ("DATABASE_MAX_OPEN_CONNECTIONS", &CONNECTIONS.to_string()),
            ("DATABASE_QUERY_TIMEOUT_MS", "5000"),
            ("GLOBAL_EMAIL_SERVER_TYPE", "smtp"),
            ("GLOBAL_EMAIL_FROM_EMAIL", "alerts@example.com"),
            ("GLOBAL_EMAIL_FROM_NAME", "OneUptime"),
            ("GLOBAL_EMAIL_SMTP_HOST", "127.0.0.1"),
            ("GLOBAL_EMAIL_SMTP_PORT", &mail_port.to_string()),
            ("GLOBAL_EMAIL_SMTP_REQUIRE_TLS", "false"),
            ("GLOBAL_EMAIL_SMTP_AUTH_TYPE", "none"),
        ]);
        let files = image()?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let db = services.db.connect().await?;
        let project = Uuid::new_v4();
        let cookie = signed_in_owner(&db, &env, Uuid::new_v4(), project).await?;
        let (severity, policy) = seed(&db, project).await?;
        let world = World {
            router: server.router.clone(),
            relay,
            db,
            cookie,
            project,
            severity,
            policy,
        };
        world.everything_works().await?;
        for waiting in [2, CONNECTIONS] {
            world.lose_postgres(waiting).await?;
            world.everything_works().await?;
        }
        let mut people = mail.lock().clone();
        people.sort();
        assert_eq!(people, ["Ada", "Ada", "Ada", "Bob", "Bob", "Bob"]);
        Ok(())
    })
}
