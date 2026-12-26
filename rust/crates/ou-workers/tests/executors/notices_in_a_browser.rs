//! A browser puts a notification in the place of the last one with the same tag, and keeps it on
//! the screen until it is closed when the notification asks for that (#19228). Here somebody is
//! told by push alone, and what their device was sent is read as it reads it.

use super::fixtures::{deps, has_been_up, run_job, run_waiting_jobs, TestResult};
use super::probe_major_release::{owned_by, person, probe, team};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use ou_config::EnvSource;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::messaging_push::UnifiedPushDeviceKeys;
use ou_notifications::push_support::generate_vapid_key_pair;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::ai_agent_status::{
    update_ai_agent_connection_status_at, AI_AGENT_STATUS_NOTICE_JOB_NAME,
    EVENT_AI_AGENT_STATUS_CHANGED_OWNER,
};
use ou_workers::executors::runner_status::{
    update_runner_live_status_at, EVENT_RUNNER_STATUS_CHANGED_OWNER,
    RUNNER_CONNECTION_NOTICE_JOB_NAME,
};
use ou_workers::owner_words::PUSH_TAG_VAR;
use ou_workers::user_notifications::{
    ChannelDispatcher, NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService,
};
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

const PROBE_STATUS_CHANGED: &str =
    "Send probe status changed notification when I am the owner of the probe";

type AnyError = Box<dyn std::error::Error>;

/// What the push service was handed, encrypted for the device.
type Pushed = Arc<Mutex<Vec<Bytes>>>;

async fn keep(State(pushed): State<Pushed>, body: Bytes) -> StatusCode {
    pushed.lock().push(body);
    StatusCode::CREATED
}

/// A project with one person, who is told by push alone.
struct World {
    pool: PgPool,
    deps: ExecutorDeps,
    project: Uuid,
    user: Uuid,
    keys: UnifiedPushDeviceKeys,
    pushed: Pushed,
}

impl World {
    /// Its person has a device of `kind`, and is told of `events` there.
    async fn new(pool: &PgPool, kind: &str, events: &[&str]) -> Result<Self, AnyError> {
        let pushed = Pushed::default();
        let app = Router::new().fallback(keep).with_state(Arc::clone(&pushed));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let vapid = generate_vapid_key_pair()?;
        let env = EnvSource::from_pairs([
            ("HOST", "status.example.com"),
            ("HTTP_PROTOCOL", "https"),
            ("ENCRYPTION_SECRET", "an encryption secret"),
            ("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1"),
            ("VAPID_PUBLIC_KEY", vapid.public_key.as_str()),
            ("VAPID_PRIVATE_KEY", vapid.private_key.as_str()),
        ]);
        let deps = deps(pool, Vec::new()).0.with_env(env);
        has_been_up(&deps).await?;
        let project: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Acme', 'acme') RETURNING _id"#,
        )
        .fetch_one(pool)
        .await?;
        let members = team(pool, project, "Members").await?;
        let user = person(pool, project, members, "ada@example.com").await?;
        let keys = UnifiedPushDeviceKeys::generate()?;
        let device = json!({
            "endpoint": format!("http://{address}/push"),
            "keys": {"p256dh": keys.p256dh, "auth": keys.auth},
        });
        sqlx::query(
            r#"INSERT INTO "UserPush" (version, "projectId", "userId", "deviceToken", "deviceType", "deviceName", "isVerified")
               VALUES (1, $1, $2, $3, $4, 'Device', TRUE)"#,
        )
        .bind(project)
        .bind(user)
        .bind(device.to_string())
        .bind(kind)
        .execute(pool)
        .await?;
        for event in events {
            sqlx::query(
                r#"INSERT INTO "UserNotificationSetting"
                     (version, "projectId", "userId", "eventType", "alertByEmail", "alertBySMS", "alertByPush")
                   VALUES (1, $1, $2, $3, FALSE, FALSE, TRUE)"#,
            )
            .bind(project)
            .bind(user)
            .bind(*event)
            .execute(pool)
            .await?;
        }
        Ok(Self {
            pool: pool.clone(),
            deps,
            project,
            user,
            keys,
            pushed,
        })
    }

    /// The titles that the screen shows by now, in the order they came: each notification in the
    /// place of the last one with its tag. With it, whether it stays there until it is closed.
    fn on_the_screen(&self) -> Result<Vec<(String, bool)>, AnyError> {
        let mut shown: Vec<Value> = Vec::new();
        for push in self.pushed.lock().iter() {
            let push: Value = serde_json::from_slice(&self.keys.decrypt_rfc8291_aes128gcm(push)?)?;
            shown.retain(|earlier| earlier["tag"] != push["tag"]);
            shown.push(push);
        }
        let shown = shown.iter().map(|push| {
            let title = push["title"].as_str().unwrap_or_default().to_string();
            (title, push["requireInteraction"] == true)
        });
        Ok(shown.collect())
    }

    /// Whoever is owed a notice of `job_name` is told.
    async fn tell(&self, job_name: &str) -> TestResult {
        let (_, failed) = run_waiting_jobs(&self.deps, job_name).await?;
        assert!(failed.is_empty(), "{failed:?}");
        Ok(())
    }

    /// The probe was last heard from `minutes` ago, and its owner is told what that changes.
    async fn probe_heard_from(&self, probe: Uuid, minutes: i64) -> TestResult {
        sqlx::query(r#"UPDATE "Probe" SET "lastAlive" = $2 WHERE _id = $1"#)
            .bind(probe)
            .bind(Utc::now() - ChronoDuration::minutes(minutes))
            .execute(&self.pool)
            .await?;
        let look = "Probe:UpdateConnectionStatus";
        run_job(&self.deps, look, JobDeadline::none()).await?;
        self.tell("Probe:TellOwnersItConnectedOrDisconnected").await
    }
}

/// Two kinds of notice whose builders name no tag, and one that names the record it is about.
#[tokio::test]
async fn a_notice_takes_only_the_place_of_its_own_kind_in_a_browser() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let kinds = [PROBE_STATUS_CHANGED, EVENT_RUNNER_STATUS_CHANGED_OWNER];
    let world = World::new(&pool, "Web", &kinds).await?;
    let to_any_address =
        ChannelDispatcher::from_executor_deps(&world.deps).with_web_push_allowlist_enforced(false);
    let notices = UserNotificationService::new(to_any_address);
    let [probes, runners] = kinds;
    for (kind, title, tag) in [
        (probes, "A probe is gone", None),
        (runners, "A Runner is gone", None),
        (probes, "The probe is back", None),
        (probes, "Another probe is gone", Some("another-probe")),
    ] {
        let mut vars = Map::new();
        if let Some(tag) = tag {
            vars.insert(PUSH_TAG_VAR.to_string(), json!(tag));
        }
        let told = notices
            .send_user_notification(&SendUserNotificationRequest {
                project_id: world.project,
                user_id: world.user,
                event_type: kind.to_string(),
                channels: NotificationChannelsScope::All,
                email_envelope: EmailEnvelope {
                    vars,
                    ..EmailEnvelope::default()
                },
                sms_message: String::new(),
                call_message: String::new(),
                push_title: title.to_string(),
                push_body: title.to_string(),
                push_url: None,
                whatsapp: None,
                telegram_html: None,
                workspace_markdown: None,
                about: NotificationAbout::default(),
            })
            .await?;
        assert_eq!((told.succeeded, told.failed), (1, 0), "{title}");
    }
    let shown = world.on_the_screen()?;
    let titles: Vec<&str> = shown.iter().map(|(title, _)| title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "A Runner is gone",
            "The probe is back",
            "Another probe is gone"
        ]
    );
    Ok(())
}

/// A phone that is told through UnifiedPush is sent what a browser is.
#[tokio::test]
async fn news_of_a_probe_an_agent_and_two_runners_stand_side_by_side() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let kinds = [
        PROBE_STATUS_CHANGED,
        EVENT_RUNNER_STATUS_CHANGED_OWNER,
        EVENT_AI_AGENT_STATUS_CHANGED_OWNER,
    ];
    let world = World::new(&pool, "UnifiedPush", &kinds).await?;
    let (project, user) = (world.project, world.user);

    let edge = probe(&pool, project, "Edge", None).await?;
    owned_by(&pool, project, edge, user).await?;
    world.probe_heard_from(edge, 15).await?;

    let now = Utc::now();
    let silent_since = now - ChronoDuration::minutes(10);
    let agent: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIAgent" (version, key, name, slug, "aiAgentVersion", "projectId", "lastAlive", "connectionStatus", "isGlobalAIAgent")
           VALUES (1, 'builder', 'Builder', 'builder', '1.0.0', $1, $2, 'connected', FALSE) RETURNING _id"#,
    )
    .bind(project)
    .bind(silent_since)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIAgentOwnerUser" (version, "projectId", "aiAgentId", "userId") VALUES (1, $1, $2, $3)"#,
    )
    .bind(project)
    .bind(agent)
    .bind(user)
    .execute(&pool)
    .await?;
    update_ai_agent_connection_status_at(&world.deps, &JobDeadline::none(), now).await?;
    world.tell(AI_AGENT_STATUS_NOTICE_JOB_NAME).await?;

    for name in ["linux", "windows"] {
        let runner: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Runner" (version, "projectId", key, name, slug, "connectionStatus", "lastAlive", "isGlobalRunner")
               VALUES (1, $1, $2, $2, $2, 'connected', $3, FALSE) RETURNING _id"#,
        )
        .bind(project)
        .bind(name)
        .bind(silent_since)
        .fetch_one(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "RunnerOwnerUser" (version, "projectId", "runnerId", "userId")
               VALUES (1, $1, $2, $3)"#,
        )
        .bind(project)
        .bind(runner)
        .bind(user)
        .execute(&pool)
        .await?;
    }
    update_runner_live_status_at(&world.deps, &JobDeadline::none(), now).await?;
    world.tell(RUNNER_CONNECTION_NOTICE_JOB_NAME).await?;

    let stays = |title: &str| (title.to_string(), true);
    let goes = |title: &str| (title.to_string(), false);
    let mut shown = world.on_the_screen()?;
    shown.sort();
    assert_eq!(
        shown,
        [
            stays("AI Agent Disconnected: Builder"),
            stays("Probe Disconnected: Edge"),
            goes("linux is offline"),
            goes("windows is offline"),
        ]
    );

    // The probe and one Runner are back: that takes the place of their being gone, and of nothing
    // else.
    world.probe_heard_from(edge, 0).await?;
    let back_at = now + ChronoDuration::minutes(7);
    sqlx::query(
        r#"UPDATE "Runner" SET "lastAlive" = $1, "connectionStatus" = 'connected' WHERE name = 'linux'"#,
    )
    .bind(back_at)
    .execute(&pool)
    .await?;
    let next_look = back_at + ChronoDuration::seconds(30);
    update_runner_live_status_at(&world.deps, &JobDeadline::none(), next_look).await?;
    world.tell(RUNNER_CONNECTION_NOTICE_JOB_NAME).await?;
    let mut shown = world.on_the_screen()?;
    shown.sort();
    assert_eq!(
        shown,
        [
            stays("AI Agent Disconnected: Builder"),
            stays("Probe Connected: Edge"),
            goes("linux is back online"),
            goes("windows is offline"),
        ]
    );
    Ok(())
}
