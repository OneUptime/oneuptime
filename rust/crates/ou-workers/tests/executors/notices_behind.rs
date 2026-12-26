//! What a job tells people goes out behind it, every method of a person on its own (#17663). A
//! mail server that takes each connection and never says a word holds up no push, no SMS, no
//! other person, no other record and no run. A run that is cut off leaves nobody half told, and
//! an owner whom nothing reached is told again by a later one.

use super::fixtures::{
    deps, has_been_up, run_job, run_waiting_jobs, server_email, start_job, TestResult,
};
use super::no_probe_can_check;
use super::probe_major_release::{owned_by, person, probe, team};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{StatusCode, Uri};
use axum::{Json, Router};
use chrono::{Duration as ChronoDuration, Utc};
use ou_config::EnvSource;
use ou_notifications::saved_telephony::save_server_telephony;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::monitors::{no_probe_can_check_job, NO_PROBE_NOTICE_JOB_NAME};
use ou_workers::executors::probe_major_release::{
    EVENT_PROBE_MAJOR_RELEASE_BEHIND, PROBE_MAJOR_RELEASE_JOB_NAME,
};
use ou_workers::executors::runner_status::{
    EVENT_RUNNER_STATUS_CHANGED_OWNER, RUNNER_CONNECTION_NOTICE_JOB_NAME,
    RUNNER_LIVE_STATUS_JOB_NAME,
};
use ou_workers::user_notifications::EVENT_INCIDENT_CREATED_OWNER;
use ou_workers::{notices_on_their_way, ExecutorDeps};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::time::{sleep, timeout};
use uuid::Uuid;

const INCIDENT_CREATED: &str = "IncidentOwner:SendCreatedResourceEmail";

/// Long enough for a busy machine, and less than the 30 seconds a mail server is given to greet.
const SOON: Duration = Duration::from_secs(20);

/// Somebody who is told by email, by SMS and by push.
#[derive(Debug, Clone, Copy)]
struct Someone {
    name: &'static str,
    phone: &'static str,
}

const ADA: Someone = Someone {
    name: "ada",
    phone: "+14155550101",
};
const BEN: Someone = Someone {
    name: "ben",
    phone: "+14155550102",
};
const CAT: Someone = Someone {
    name: "cat",
    phone: "+14155550103",
};

impl Someone {
    fn device(self) -> String {
        format!("ExponentPushToken[{}]", self.name)
    }
}

/// The server's push relay and its SMS gateway: they answer at once, always the same.
#[derive(Debug, Clone)]
struct Outside {
    answer: StatusCode,
    /// The path of each request, and whom it was for.
    asked: Arc<Mutex<Vec<(String, String)>>>,
}

async fn answers(
    State(outside): State<Outside>,
    uri: Uri,
    body: Bytes,
) -> (StatusCode, Json<Value>) {
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let to = body["to"].as_str().unwrap_or_default().to_string();
    let asked = (uri.path().to_string(), to);
    outside.asked.lock().push(asked);
    (outside.answer, Json(json!({})))
}

/// A project on a server that sends its pushes and its SMS through `outside`.
struct World {
    pool: PgPool,
    deps: ExecutorDeps,
    outside: Outside,
    project: Uuid,
    team: Uuid,
    state: Uuid,
    severity: Uuid,
}

impl World {
    async fn new(pool: &PgPool, answer: StatusCode) -> Result<Self, Box<dyn std::error::Error>> {
        let outside = Outside {
            answer,
            asked: Arc::default(),
        };
        let app = Router::new().fallback(answers).with_state(outside.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let gateway = json!({
            "callAndSmsProvider": "Gateway",
            "callAndSmsGatewayUrl": format!("http://{address}/sms"),
            "callAndSmsGatewaySecret": "gateway-secret",
        });
        save_server_telephony(pool, &gateway).await?;
        let relay = format!("http://{address}/push");
        let env = EnvSource::from_pairs([
            ("HOST", "status.example.com"),
            ("HTTP_PROTOCOL", "https"),
            ("APP_VERSION", "10.0.0"),
            ("ENCRYPTION_SECRET", "an encryption secret"),
            ("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1"),
            ("PUSH_NOTIFICATION_RELAY_URL", relay.as_str()),
        ]);
        let project: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Project" (version, name, slug, "enableSmsNotifications")
               VALUES (1, 'Acme', 'acme', TRUE) RETURNING _id"#,
        )
        .fetch_one(pool)
        .await?;
        let state: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order", "isCreatedState")
               VALUES (1, $1, 'Open', 'open', '#ff0000', 1, TRUE) RETURNING _id"#,
        )
        .bind(project)
        .fetch_one(pool)
        .await?;
        let severity: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
               VALUES (1, $1, 'Critical', 'critical', '#ff0000', 1) RETURNING _id"#,
        )
        .bind(project)
        .fetch_one(pool)
        .await?;
        Ok(Self {
            pool: pool.clone(),
            deps: deps(pool, Vec::new()).0.with_env(env),
            outside,
            project,
            team: team(pool, project, "Members").await?,
            state,
            severity,
        })
    }

    /// The same, with a mail server that takes every connection and never says a word.
    async fn with_a_silent_mail_server(pool: &PgPool) -> Result<Self, Box<dyn std::error::Error>> {
        let world = Self::new(pool, StatusCode::OK).await?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = i32::from(listener.local_addr()?.port());
        tokio::spawn(async move {
            let mut taken = Vec::new();
            while let Ok((connection, _)) = listener.accept().await {
                taken.push(connection);
            }
        });
        server_email(pool).await?;
        sqlx::query(r#"UPDATE "GlobalConfig" SET "smtpHost" = '127.0.0.1', "smtpPort" = $1"#)
            .bind(port)
            .execute(pool)
            .await?;
        Ok(world)
    }

    /// The job `job_name` tells people what they are owed meanwhile. It waits for every email, to
    /// tell those again who could not be told.
    fn tell_owed(&self, job_name: &'static str) {
        let worker = self.deps.clone();
        tokio::spawn(async move { run_waiting_jobs(&worker, job_name).await.is_ok() });
    }

    /// `who`, in the project, told of `events` by all three methods.
    async fn member(&self, who: Someone, events: &[&str]) -> Result<Uuid, sqlx::Error> {
        let email = format!("{}@example.com", who.name);
        let user = person(&self.pool, self.project, self.team, &email).await?;
        for (statement, value) in [
            (
                r#"INSERT INTO "UserSMS" (version, "projectId", "userId", phone, "isVerified", "verificationCode")
                   VALUES (1, $1, $2, $3, TRUE, '000000')"#,
                who.phone.to_string(),
            ),
            (
                r#"INSERT INTO "UserPush" (version, "projectId", "userId", "deviceToken", "deviceType", "deviceName", "isVerified")
                   VALUES (1, $1, $2, $3, 'ios', 'Phone', TRUE)"#,
                who.device(),
            ),
        ] {
            sqlx::query(statement)
                .bind(self.project)
                .bind(user)
                .bind(value)
                .execute(&self.pool)
                .await?;
        }
        sqlx::query(
            r#"INSERT INTO "UserNotificationEmailRollupSetting" (version, "projectId", "userId", "isEnabled")
               VALUES (1, $1, $2, FALSE)"#,
        )
        .bind(self.project)
        .bind(user)
        .execute(&self.pool)
        .await?;
        for event in events {
            sqlx::query(
                r#"INSERT INTO "UserNotificationSetting"
                     (version, "projectId", "userId", "eventType", "alertByEmail", "alertBySMS", "alertByPush")
                   VALUES (1, $1, $2, $3, TRUE, TRUE, TRUE)"#,
            )
            .bind(self.project)
            .bind(user)
            .bind(*event)
            .execute(&self.pool)
            .await?;
        }
        Ok(user)
    }

    /// An incident of two minutes ago that `owners` own: for the first minute a page may still
    /// reach them, which tells them too.
    async fn incident(&self, title: &str, owners: &[Uuid]) -> Result<Uuid, sqlx::Error> {
        let incident: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Incident"
                 (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId",
                  "createdAt")
               VALUES (1, $1, $2, $3, $4, $5, now() - interval '2 minutes') RETURNING _id"#,
        )
        .bind(self.project)
        .bind(title)
        .bind(format!("incident-{}", Uuid::new_v4().simple()))
        .bind(self.state)
        .bind(self.severity)
        .fetch_one(&self.pool)
        .await?;
        for owner in owners {
            sqlx::query(
                r#"INSERT INTO "IncidentOwnerUser" (version, "projectId", "incidentId", "userId")
                   VALUES (1, $1, $2, $3)"#,
            )
            .bind(self.project)
            .bind(incident)
            .bind(owner)
            .execute(&self.pool)
            .await?;
        }
        Ok(incident)
    }

    /// Runs `job_name` and waits for nothing it tells people.
    async fn start(&self, job_name: &str) -> TestResult {
        start_job(&self.deps, job_name, JobDeadline::none()).await?;
        Ok(())
    }

    /// Whom `path` was asked to tell, sorted.
    fn asked(&self, path: &str) -> Vec<String> {
        let asked = self.outside.asked.lock();
        let mut to: Vec<String> = asked
            .iter()
            .filter(|(at, _)| at == path)
            .map(|(_, to)| to.clone())
            .collect();
        to.sort();
        to
    }

    /// Waits until each of `people` was told `times` by push and by SMS, while the emails to them
    /// still wait for the mail server.
    async fn are_told(&self, people: &[Someone], times: usize) -> TestResult {
        let mut devices = Vec::new();
        let mut phones = Vec::new();
        for someone in people {
            devices.extend(vec![someone.device(); times]);
            phones.extend(vec![someone.phone.to_string(); times]);
        }
        devices.sort();
        phones.sort();
        let told = async {
            while self.asked("/push") != devices || self.asked("/sms") != phones {
                sleep(Duration::from_millis(20)).await;
            }
        };
        if timeout(SOON, told).await.is_err() {
            let (pushes, texts) = (self.asked("/push"), self.asked("/sms"));
            return Err(format!("by push: {pushes:?}, by SMS: {texts:?}").into());
        }
        assert!(notices_on_their_way::left() > 0, "the emails wait");
        Ok(())
    }
}

#[tokio::test]
async fn a_silent_mail_server_holds_up_no_push_and_no_sms_to_an_owner() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::with_a_silent_mail_server(&pool).await?;
    let ada = world.member(ADA, &[EVENT_INCIDENT_CREATED_OWNER]).await?;
    world.incident("Checkout is down", &[ada]).await?;
    world.start(INCIDENT_CREATED).await?;
    world.are_told(&[ADA], 1).await
}

#[tokio::test]
async fn a_silent_mail_server_holds_up_no_other_owner_and_no_other_record() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::with_a_silent_mail_server(&pool).await?;
    let all = [ADA, BEN, CAT];
    let mut owners = Vec::new();
    for someone in all {
        owners.push(
            world
                .member(someone, &[EVENT_INCIDENT_CREATED_OWNER])
                .await?,
        );
    }
    for number in 1..=10 {
        world
            .incident(&format!("Incident {number}"), &owners)
            .await?;
    }
    world.start(INCIDENT_CREATED).await?;
    world.are_told(&all, 10).await
}

/// The notices on a Runner, on a probe, on the monitors of a probe and on one that nobody checks
/// go out the same way as those of an incident.
#[tokio::test]
async fn a_silent_mail_server_holds_up_no_notice_on_a_runner_a_probe_or_a_monitor() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::with_a_silent_mail_server(&pool).await?;
    has_been_up(&world.deps).await?;
    let events = [
        EVENT_RUNNER_STATUS_CHANGED_OWNER,
        EVENT_PROBE_MAJOR_RELEASE_BEHIND,
        "Send probe status changed notification when I am the owner of the probe",
        "Send monitor notification when probe status changes",
        "Send monitor notification when no probes are monitoring the monitor",
    ];
    let both = [ADA, BEN];
    let ada = world.member(ADA, &events).await?;
    let ben = world.member(BEN, &events).await?;

    let runner: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Runner" (version, "projectId", key, name, slug, "connectionStatus", "lastAlive", "isGlobalRunner")
           VALUES (1, $1, 'runner-key', 'Runner', 'runner', 'connected', NOW() - interval '10 minutes', FALSE)
           RETURNING _id"#,
    )
    .bind(world.project)
    .fetch_one(&pool)
    .await?;
    for owner in [ada, ben] {
        sqlx::query(
            r#"INSERT INTO "RunnerOwnerUser" (version, "projectId", "runnerId", "userId")
               VALUES (1, $1, $2, $3)"#,
        )
        .bind(world.project)
        .bind(runner)
        .bind(owner)
        .execute(&pool)
        .await?;
    }
    world.start(RUNNER_LIVE_STATUS_JOB_NAME).await?;
    world.tell_owed(RUNNER_CONNECTION_NOTICE_JOB_NAME);
    world.are_told(&both, 1).await?;

    let edge = probe(&pool, world.project, "Edge", Some("8.0.0")).await?;
    for owner in [ada, ben] {
        owned_by(&pool, world.project, edge, owner).await?;
    }
    world.start(PROBE_MAJOR_RELEASE_JOB_NAME).await?;
    world.are_told(&both, 2).await?;

    // The probe goes silent: its owners are told, and those of the one monitor it checks.
    let handed = Utc::now() - ChronoDuration::minutes(20);
    let monitor = no_probe_can_check::monitor(&pool, world.project, ada, handed).await?;
    for statement in [
        r#"INSERT INTO "MonitorOwnerUser" (version, "projectId", "monitorId", "userId")
           SELECT 1, "projectId", _id, $1 FROM "Monitor""#,
        r#"UPDATE "MonitorProbe" SET "probeId" = $1"#,
        r#"UPDATE "Probe" SET "lastAlive" = NOW() - interval '15 minutes' WHERE _id = $1"#,
    ] {
        let of = if statement.starts_with("INSERT") {
            ben
        } else {
            edge
        };
        sqlx::query(statement).bind(of).execute(&pool).await?;
    }
    world.start("Probe:UpdateConnectionStatus").await?;
    world.tell_owed("Probe:TellOwnersItConnectedOrDisconnected");
    world.are_told(&both, 4).await?;

    let job = no_probe_can_check_job(&[monitor], "No browser.", Utc::now());
    no_probe_can_check::start(&world.deps, job).await?;
    world.tell_owed(NO_PROBE_NOTICE_JOB_NAME);
    world.are_told(&both, 5).await
}

/// A run is cut off by its time limit, or with its server. Whoever it noted as told gets every
/// notice, once.
#[tokio::test]
async fn a_run_that_is_cut_off_leaves_nobody_half_told() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::with_a_silent_mail_server(&pool).await?;
    let ada = world.member(ADA, &[EVENT_INCIDENT_CREATED_OWNER]).await?;
    world.incident("Checkout is down", &[ada]).await?;
    world.start(INCIDENT_CREATED).await?;
    world.are_told(&[ADA], 1).await?;

    // While the email to Ada hangs, the next run has noted Ben and Cat as told and waits to read
    // by which methods.
    let mut owners = Vec::new();
    for someone in [BEN, CAT] {
        owners.push(
            world
                .member(someone, &[EVENT_INCIDENT_CREATED_OWNER])
                .await?,
        );
    }
    world.incident("Search is slow", &owners).await?;
    let mut held = pool.begin().await?;
    sqlx::query(r#"LOCK TABLE "UserNotificationSetting" IN ACCESS EXCLUSIVE MODE"#)
        .execute(&mut *held)
        .await?;
    let worker = world.deps.clone();
    let run = tokio::spawn(async move {
        let ran = start_job(&worker, INCIDENT_CREATED, JobDeadline::none()).await;
        ran.is_ok()
    });
    let both_are_noted = async {
        let noted = r#"SELECT COUNT(*) FROM "OwnerNotificationDelivery"
                       WHERE status = 'Sending' AND "userId" = ANY($1)"#;
        loop {
            let noted: i64 = sqlx::query_scalar(noted)
                .bind(&owners)
                .fetch_one(&pool)
                .await?;
            if noted == 2 {
                return Ok::<_, sqlx::Error>(());
            }
            sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(SOON, both_are_noted).await??;
    run.abort();
    assert!(run.await.is_err_and(|error| error.is_cancelled()));
    held.rollback().await?;
    world.are_told(&[ADA, BEN, CAT], 1).await?;

    // The next run tells nobody again. That somebody was told is written a moment after it.
    world.start(INCIDENT_CREATED).await?;
    let all_are_written = async {
        loop {
            let told: Vec<(String, i32)> =
                sqlx::query_as(r#"SELECT status, attempts FROM "OwnerNotificationDelivery""#)
                    .fetch_all(&pool)
                    .await?;
            if told.iter().all(|(status, _)| status != "Sending") {
                return Ok::<_, sqlx::Error>(told);
            }
            sleep(Duration::from_millis(20)).await;
        }
    };
    let told = timeout(SOON, all_are_written).await??;
    assert_eq!(told, vec![("Sent".to_string(), 1); 3]);
    world.are_told(&[ADA, BEN, CAT], 1).await
}

/// Better than in Node, which marks an owner as told whatever came of it.
#[tokio::test]
async fn an_owner_whom_nothing_reached_is_told_again_up_to_five_times() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    // No mail server is set up, and the push relay and the SMS gateway refuse everything.
    let world = World::new(&pool, StatusCode::BAD_REQUEST).await?;
    let ada = world.member(ADA, &[EVENT_INCIDENT_CREATED_OWNER]).await?;
    world.incident("Checkout is down", &[ada]).await?;
    for (run, status) in [
        (1, "Pending"),
        (2, "Pending"),
        (3, "Pending"),
        (4, "Pending"),
        (5, "Failed"),
        (6, "Failed"),
    ] {
        run_job(&world.deps, INCIDENT_CREATED, JobDeadline::none()).await?;
        let times = run.min(5);
        let row: (String, i32) =
            sqlx::query_as(r#"SELECT status, attempts FROM "OwnerNotificationDelivery""#)
                .fetch_one(&pool)
                .await?;
        assert_eq!(
            row,
            (status.to_string(), i32::try_from(times)?),
            "run {run}"
        );
        assert_eq!(world.asked("/push"), vec![ADA.device(); times], "run {run}");
        assert_eq!(
            world.asked("/sms"),
            vec![ADA.phone.to_string(); times],
            "run {run}"
        );
        // A run leaves alone whom another one told a moment ago.
        sqlx::query(
            r#"UPDATE "OwnerNotificationDelivery"
               SET "attemptedAt" = "attemptedAt" - interval '10 minutes'"#,
        )
        .execute(&pool)
        .await?;
    }
    Ok(())
}
