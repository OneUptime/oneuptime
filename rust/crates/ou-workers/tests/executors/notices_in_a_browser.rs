//! A browser puts a notification in the place of the last one with the same tag, and keeps it on
//! the screen until it is closed when the notification asks for that (#19228). So what is said of
//! one record takes only the place of what was said of it before (#20915). Here somebody is told
//! by push alone, and what their device was sent is read as it reads it.

use super::fixtures::{deps, has_been_up, run_job, run_waiting_jobs, TestResult};
use super::probe_major_release::{owned_by, person, probe, team};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use ou_config::EnvSource;
use ou_jobs::PgJobQueue;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::messaging_push::UnifiedPushDeviceKeys;
use ou_notifications::missed_calls::{CallEnd, TELL_OWNERS_OF_MISSED_CALL_JOB};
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
    UserNotificationService, EVENT_INCIDENT_CREATED_OWNER, EVENT_INCOMING_CALL_MISSED,
    EVENT_MONITOR_STATUS_CHANGED,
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
const MONITORS_OF_A_PROBE: &str = "Send monitor notification when probe status changes";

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
    /// The status of a monitor that is well.
    operational: Uuid,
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
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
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
        let operational: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, "isOperationalState", priority)
               VALUES (1, $1, 'Operational', 'operational', '#00ff00', TRUE, 1) RETURNING _id"#,
        )
        .bind(project)
        .fetch_one(pool)
        .await?;
        Ok(Self {
            pool: pool.clone(),
            deps,
            project,
            user,
            operational,
            keys,
            pushed,
        })
    }

    /// Writes a row of the project's with these `columns`, and answers its id.
    async fn write(&self, table: &str, columns: Value) -> Result<Uuid, AnyError> {
        let mut row = json!({ "_id": Uuid::new_v4(), "version": 1, "projectId": self.project });
        for (column, value) in columns.as_object().ok_or("a row is an object")? {
            row[column] = value.clone();
        }
        let columns = row.as_object().ok_or("a row is an object")?.keys();
        let names: Vec<String> = columns.map(|column| format!(r#""{column}""#)).collect();
        let names = names.join(", ");
        let insert = format!(
            r#"INSERT INTO "{table}" ({names})
               SELECT {names} FROM jsonb_populate_record(NULL::"{table}", $1) RETURNING "_id""#
        );
        let id = sqlx::query_scalar(sqlx::AssertSqlSafe(insert)).bind(row);
        Ok(id.fetch_one(&self.pool).await?)
    }

    /// A monitor of the person's in `project`; `probe` alone checks it.
    async fn monitor(
        &self,
        project: Uuid,
        name: &str,
        probe: Option<Uuid>,
    ) -> Result<Uuid, AnyError> {
        let monitor = json!({
            "projectId": project, "name": name, "slug": Uuid::new_v4(), "monitorType": "Website",
            "currentMonitorStatusId": self.operational,
        });
        let monitor = self.write("Monitor", monitor).await?;
        let owner = json!({ "projectId": project, "monitorId": monitor, "userId": self.user });
        self.write("MonitorOwnerUser", owner).await?;
        if let Some(probe) = probe {
            let check = json!({
                "projectId": project, "monitorId": monitor, "probeId": probe, "isEnabled": true,
            });
            self.write("MonitorProbe", check).await?;
        }
        Ok(monitor)
    }

    /// The monitor's status is this one from now on, and its owner is told.
    async fn monitor_becomes(&self, monitor: Uuid, status: Uuid) -> TestResult {
        let change = json!({
            "monitorId": monitor, "monitorStatusId": status, "startsAt": Utc::now(),
            "isOwnerNotified": false,
        });
        self.write("MonitorStatusTimeline", change).await?;
        let tell = "MonitorOwner:SendStatusChangeEmail";
        run_job(&self.deps, tell, JobDeadline::none()).await?;
        Ok(())
    }

    /// The titles that the screen shows by now, sorted.
    fn shown(&self) -> Result<Vec<String>, AnyError> {
        let shown = self.on_the_screen()?.into_iter();
        let mut titles: Vec<String> = shown.map(|(title, _)| title).collect();
        titles.sort();
        Ok(titles)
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

/// Two of each. A phone that is told through UnifiedPush is sent what a browser is.
#[tokio::test]
async fn news_of_probes_agents_and_runners_stand_side_by_side() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let kinds = [
        PROBE_STATUS_CHANGED,
        EVENT_RUNNER_STATUS_CHANGED_OWNER,
        EVENT_AI_AGENT_STATUS_CHANGED_OWNER,
    ];
    let world = World::new(&pool, "UnifiedPush", &kinds).await?;
    let (project, user) = (world.project, world.user);

    let mut probes = Vec::new();
    for name in ["Edge", "Harbor"] {
        let probe = probe(&pool, project, name, None).await?;
        owned_by(&pool, project, probe, user).await?;
        world.probe_heard_from(probe, 15).await?;
        probes.push(probe);
    }

    let now = Utc::now();
    let silent_since = now - ChronoDuration::minutes(10);
    for name in ["Builder", "Reviewer"] {
        let agent = json!({
            "key": name, "name": name, "slug": name, "aiAgentVersion": "1.0.0",
            "lastAlive": silent_since, "connectionStatus": "connected", "isGlobalAIAgent": false,
        });
        let agent = world.write("AIAgent", agent).await?;
        let owner = json!({ "aiAgentId": agent, "userId": user });
        world.write("AIAgentOwnerUser", owner).await?;
    }
    update_ai_agent_connection_status_at(&world.deps, &JobDeadline::none(), now).await?;
    world.tell(AI_AGENT_STATUS_NOTICE_JOB_NAME).await?;

    for name in ["linux", "windows"] {
        let runner = json!({
            "key": name, "name": name, "slug": name, "lastAlive": silent_since,
            "connectionStatus": "connected", "isGlobalRunner": false,
        });
        let runner = world.write("Runner", runner).await?;
        let owner = json!({ "runnerId": runner, "userId": user });
        world.write("RunnerOwnerUser", owner).await?;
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
            stays("AI Agent Disconnected: Reviewer"),
            stays("Probe Disconnected: Edge"),
            stays("Probe Disconnected: Harbor"),
            goes("linux is offline"),
            goes("windows is offline"),
        ]
    );

    // One of each is back: that takes the place of its being gone, and of nothing else.
    world.probe_heard_from(probes[0], 0).await?;
    let back_at = now + ChronoDuration::minutes(7);
    for is_back in [
        r#"UPDATE "AIAgent" SET "lastAlive" = $1 WHERE name = 'Builder'"#,
        r#"UPDATE "Runner" SET "lastAlive" = $1, "connectionStatus" = 'connected' WHERE name = 'linux'"#,
    ] {
        sqlx::query(is_back).bind(back_at).execute(&pool).await?;
    }
    let next_look = back_at + ChronoDuration::seconds(30);
    update_ai_agent_connection_status_at(&world.deps, &JobDeadline::none(), next_look).await?;
    world.tell(AI_AGENT_STATUS_NOTICE_JOB_NAME).await?;
    update_runner_live_status_at(&world.deps, &JobDeadline::none(), next_look).await?;
    world.tell(RUNNER_CONNECTION_NOTICE_JOB_NAME).await?;
    let mut shown = world.on_the_screen()?;
    shown.sort();
    assert_eq!(
        shown,
        [
            stays("AI Agent Connected: Builder"),
            stays("AI Agent Disconnected: Reviewer"),
            stays("Probe Connected: Edge"),
            stays("Probe Disconnected: Harbor"),
            goes("linux is back online"),
            goes("windows is offline"),
        ]
    );
    Ok(())
}

/// Two incidents at once, and what becomes of two monitors: that one is well again says nothing
/// of the other, which is still offline.
#[tokio::test]
async fn news_of_a_record_takes_no_place_of_another_records() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let events = [EVENT_INCIDENT_CREATED_OWNER, EVENT_MONITOR_STATUS_CHANGED];
    let world = World::new(&pool, "UnifiedPush", &events).await?;
    let state = json!({
        "name": "Open", "slug": "open", "color": "#ff0000", "order": 1, "isCreatedState": true,
    });
    let state = world.write("IncidentState", state).await?;
    let severity =
        json!({ "name": "Critical", "slug": "critical", "color": "#ff0000", "order": 1 });
    let severity = world.write("IncidentSeverity", severity).await?;
    for title in ["Checkout is down", "Search is down"] {
        let incident = json!({
            "title": title, "slug": title, "currentIncidentStateId": state,
            "incidentSeverityId": severity,
            // For the first minute a page may still reach the owner, which tells them too.
            "createdAt": Utc::now() - ChronoDuration::minutes(2),
        });
        let incident = world.write("Incident", incident).await?;
        let owner = json!({ "incidentId": incident, "userId": world.user });
        world.write("IncidentOwnerUser", owner).await?;
    }
    let tell = "IncidentOwner:SendCreatedResourceEmail";
    run_job(&world.deps, tell, JobDeadline::none()).await?;
    let incidents = [
        "New Incident: Checkout is down",
        "New Incident: Search is down",
    ];
    assert_eq!(world.shown()?, incidents);

    let offline = json!({
        "name": "Offline", "slug": "offline", "color": "#ff0000", "priority": 2,
        "isOfflineState": true,
    });
    let offline = world.write("MonitorStatus", offline).await?;
    let operational = world.operational;
    let api = world.monitor(world.project, "API", None).await?;
    let website = world.monitor(world.project, "Website", None).await?;
    for (monitor, becomes, says) in [
        (api, offline, ["Monitor Offline: API"].as_slice()),
        (
            website,
            offline,
            &["Monitor Offline: API", "Monitor Offline: Website"],
        ),
        (
            website,
            operational,
            &["Monitor Offline: API", "Monitor Operational: Website"],
        ),
        (
            api,
            operational,
            &["Monitor Operational: API", "Monitor Operational: Website"],
        ),
    ] {
        world.monitor_becomes(monitor, becomes).await?;
        assert_eq!(world.shown()?, [says, &incidents].concat());
    }
    Ok(())
}

#[tokio::test]
async fn two_missed_calls_are_two_notifications() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(&pool, "UnifiedPush", &[EVENT_INCOMING_CALL_MISSED]).await?;
    let hotline = json!({
        "name": "Hotline", "slug": "hotline", "routingPhoneNumber": "+14155550102",
        "isEnabled": true,
    });
    let policy = world.write("IncomingCallPolicy", hotline).await?;
    let owner = json!({ "incomingCallPolicyId": policy, "userId": world.user });
    world.write("IncomingCallPolicyOwnerUser", owner).await?;
    for call in ["call-1", "call-2"] {
        let rings = json!({
            "incomingCallPolicyId": policy, "callerPhoneNumber": "+14155550199",
            "routingPhoneNumber": "+14155550102", "callProviderCallId": call, "status": "Ringing",
            "currentEscalationRuleOrder": 1, "repeatCount": 0, "startedAt": Utc::now(),
        });
        world.write("IncomingCallLog", rings).await?;
        let hangs_up = CallEnd {
            incoming_call_policy_id: policy,
            call_provider_call_id: call.to_string(),
            ended_at: Utc::now(),
        };
        assert_eq!(hangs_up.write(&pool).await?, 1);
    }
    world.tell(TELL_OWNERS_OF_MISSED_CALL_JOB).await?;
    assert_eq!(world.shown()?, ["Missed call to Hotline"; 2]);
    Ok(())
}

/// Two of the server's own probes check monitors in two projects of the same person. That a probe
/// is back takes the place of its being gone in each project, though it opens another page.
#[tokio::test]
async fn what_a_probe_means_for_the_monitors_of_each_project_is_said_apart() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(&pool, "UnifiedPush", &[MONITORS_OF_A_PROBE]).await?;
    let user = world.user;
    let globex: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Globex', 'globex') RETURNING _id"#,
    )
    .fetch_one(&pool)
    .await?;
    let theirs = team(&pool, globex, "Theirs").await?;
    let joins = format!(
        r#"INSERT INTO "TeamMember" (version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES (1, '{globex}', '{theirs}', '{user}', TRUE);
           INSERT INTO "UserPush" (version, "projectId", "userId", "deviceToken", "deviceType", "deviceName", "isVerified")
           SELECT 1, '{globex}', "userId", "deviceToken", "deviceType", "deviceName", TRUE FROM "UserPush";
           INSERT INTO "UserNotificationSetting" (version, "projectId", "userId", "eventType", "alertByEmail", "alertByPush")
           SELECT 1, '{globex}', "userId", "eventType", "alertByEmail", "alertByPush" FROM "UserNotificationSetting";"#
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(joins))
        .execute(&pool)
        .await?;
    let mut probes = Vec::new();
    for name in ["Frankfurt", "Virginia"] {
        let probe = probe(&pool, world.project, name, None).await?;
        for project in [world.project, globex] {
            for monitor in ["API", "Website"] {
                let monitor = format!("{monitor} from {name}");
                world.monitor(project, &monitor, Some(probe)).await?;
            }
        }
        probes.push(probe);
    }
    sqlx::query(r#"UPDATE "Probe" SET "isGlobalProbe" = TRUE, "projectId" = NULL"#)
        .execute(&pool)
        .await?;

    for probe in &probes {
        world.probe_heard_from(*probe, 15).await?;
    }
    let (frankfurt, virginia) = (
        "Probe Disconnected: Frankfurt",
        "Probe Disconnected: Virginia",
    );
    assert_eq!(world.shown()?, [frankfurt, frankfurt, virginia, virginia]);
    world.probe_heard_from(probes[0], 0).await?;
    let is_back = "Probe Connected: Frankfurt";
    assert_eq!(world.shown()?, [is_back, is_back, virginia, virginia]);
    Ok(())
}
