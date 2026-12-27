//! A new incident, episode and maintenance event reach a subscriber of a status page once
//! (#16946), over a real PostgreSQL: each is created through the service every write runs through,
//! with its hooks, and the worker's jobs send what waits. The first state is in the message about
//! the new record; the next one is a message of its own.

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CreateBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
    UpdateBy,
};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_jobs::PgJobQueue;
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_notifications::test_mail::TestMail;
use ou_testkit::TestPgDatabase;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::status_page_subscribers::{
    run_subscriber_notification_job, SubscriberNotificationJobKind,
};
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::future::Future;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use uuid::Uuid;

mod already_over;
mod sent_again;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// What a server worker's thread has: a create runs hooks that create more inside them.
const DEEP_HOOKS_STACK_BYTES: usize = 2 * 1024 * 1024;

/// The jobs about a new record and about its states.
const JOBS: [SubscriberNotificationJobKind; 6] = [
    SubscriberNotificationJobKind::IncidentCreated,
    SubscriberNotificationJobKind::IncidentStateChanged,
    SubscriberNotificationJobKind::EpisodeCreated,
    SubscriberNotificationJobKind::EpisodeStateChanged,
    SubscriberNotificationJobKind::ScheduledMaintenanceCreated,
    SubscriberNotificationJobKind::ScheduledMaintenanceStateChanged,
];

fn on_a_deep_stack<F>(test: fn() -> F) -> TestResult
where
    F: Future<Output = TestResult> + 'static,
{
    let joined = std::thread::Builder::new()
        .stack_size(DEEP_HOOKS_STACK_BYTES)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(test())
        })?
        .join();
    joined.map_err(|_| "the test's thread panicked")?
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// A project with a monitor on one status page, and a subscriber whose webhook keeps the kind of
/// each message.
struct Page {
    _db: TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    deps: ExecutorDeps,
    project: Uuid,
    posted: Arc<Mutex<Vec<String>>>,
    mail: TestMail,
}

/// What the project's records name.
struct Shop {
    severity: Uuid,
    monitor: Uuid,
    status_page: Uuid,
    /// The states that a record moves into after its first.
    acknowledged: Uuid,
    ongoing: Uuid,
    /// The one in which an incident is over.
    resolved: Uuid,
}

impl Page {
    async fn new() -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let mut hooks = PgHookRegistry::new();
        register_base_model_hooks(
            &mut hooks,
            &ModelHookDeps::default().with_postgres(pool.clone()),
        )?;
        register_model_hooks(
            &mut hooks,
            &IncidentsHookDeps::new(false).with_postgres(pool.clone()),
        )?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        ));
        let mail = TestMail::default();
        let deps = ExecutorDeps::new(
            pool.clone(),
            Arc::clone(&service),
            Arc::new(LocalCacheBackend::new(1_000)),
        )
        .with_mail_service(mail.service(Arc::clone(&service)))
        .with_env(EnvSource::from_pairs([(
            "PRIVATE_NETWORK_WEBHOOK_ALLOWLIST",
            "127.0.0.1",
        )]));
        Ok(Some(Self {
            _db: db,
            pool,
            service,
            deps,
            project: Uuid::new_v4(),
            posted: Arc::default(),
            mail,
        }))
    }

    /// The address that keeps the kind of each message it is sent.
    async fn webhook(&self) -> TestResult<String> {
        let keep = |State(posted): State<Arc<Mutex<Vec<String>>>>, Json(body): Json<Value>| async move {
            let kind = body["eventType"].as_str().unwrap_or_default();
            posted.lock().await.push(kind.to_string());
            StatusCode::OK
        };
        let app = Router::new()
            .route("/hook", post(keep))
            .with_state(Arc::clone(&self.posted));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = format!("http://{}/hook", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(address)
    }

    /// Writes a row as it is.
    async fn row(&self, table: &str, with: Value) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let mut row = object(json!({ "_id": id, "version": 1, "slug": id }));
        if table != "Project" {
            row.insert("projectId".to_string(), json!(self.project));
        }
        row.extend(object(with));
        let descriptor = find_table(table).ok_or("no table")?;
        row.retain(|column, _| ou_db_pg::metadata::find_column(descriptor, column).is_some());
        let columns: Vec<String> = row.keys().map(|column| format!("\"{column}\"")).collect();
        let columns = columns.join(", ");
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ({columns})
               SELECT {columns} FROM json_populate_record(NULL::"{table}", $1::json)"#
        )))
        .bind(Value::Object(row))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// A project with its states, a monitor on one status page, and a subscriber to that page.
    async fn seed(&self) -> TestResult<Shop> {
        let project = json!({ "_id": self.project, "name": "Shop" });
        self.row("Project", project).await?;
        let state = |table: &'static str, name: &str, order: i32, flag: &str| {
            let state = json!({ "name": name, "color": "#2563eb", "order": order, flag: true });
            self.row(table, state)
        };
        state("IncidentState", "Identified", 1, "isCreatedState").await?;
        let acknowledged = state("IncidentState", "Acknowledged", 2, "isAcknowledgedState").await?;
        let resolved = state("IncidentState", "Resolved", 3, "isResolvedState").await?;
        let maintenance = "ScheduledMaintenanceState";
        state(maintenance, "Scheduled", 1, "isScheduledState").await?;
        let ongoing = state(maintenance, "Ongoing", 2, "isOngoingState").await?;
        state(maintenance, "Ended", 3, "isEndedState").await?;
        state(maintenance, "Completed", 4, "isResolvedState").await?;
        let severity = json!({ "name": "Major", "color": "#dc2626", "order": 1 });
        let severity = self.row("IncidentSeverity", severity).await?;
        let status = json!({ "name": "Operational", "color": "#10b981", "priority": 1, "isOperationalState": true });
        let status = self.row("MonitorStatus", status).await?;
        let monitor = json!({ "name": "Checkout", "monitorType": "Website", "currentMonitorStatusId": status });
        let monitor = self.row("Monitor", monitor).await?;
        let status_page = json!({
            "name": "Shop status",
            "isPublicStatusPage": true,
            "sendSubscriberNotifications": true,
            "enableEmailSubscribers": true,
            "enableWebhookSubscribers": true,
        });
        let status_page = self.row("StatusPage", status_page).await?;
        let resource = json!({ "statusPageId": status_page, "monitorId": monitor, "displayName": "Checkout", "order": 1 });
        self.row("StatusPageResource", resource).await?;
        let subscriber = json!({
            "statusPageId": status_page,
            "subscriberWebhook": self.webhook().await?,
            "isAddedByTeam": true,
            "isSubscribedToAllResources": true,
            "isSubscribedToAllEventTypes": true,
            "isSubscriptionConfirmed": true,
        });
        self.row("StatusPageSubscriber", subscriber).await?;
        Ok(Shop {
            severity,
            monitor,
            status_page,
            acknowledged,
            ongoing,
            resolved,
        })
    }

    /// Creates a record as the Dashboard and the API do.
    async fn create(&self, table: &str, record: Value, misc: Value) -> TestResult<Uuid> {
        let mut record = object(record);
        record.insert("projectId".to_string(), json!(self.project));
        let mut create = CreateBy::new(record, InteractionProps::root());
        create.misc_data_props = object(misc);
        let created = self
            .service
            .create_with(find_table(table).ok_or("no table")?, create)
            .await?;
        let id = created.record.get("_id").and_then(Value::as_str);
        Ok(id.ok_or("no id")?.parse()?)
    }

    /// Changes a record as they do.
    async fn update(&self, table: &str, id: Uuid, change: Value, misc: Value) -> TestResult {
        let mut update = UpdateBy::by_id(id, object(change), InteractionProps::root());
        update.misc_data_props = object(misc);
        let table = find_table(table).ok_or("no table")?;
        assert_eq!(self.service.update_by(table, update).await?, 1);
        Ok(())
    }

    /// Runs the jobs, and takes the kind of each message that was sent since the last time.
    async fn told(&self) -> TestResult<Vec<String>> {
        for job in JOBS {
            run_subscriber_notification_job(&self.deps, &JobDeadline::none(), job)
                .await
                .map_err(|err| err.to_string())?;
        }
        Ok(std::mem::take(&mut *self.posted.lock().await))
    }
}

#[test]
fn a_new_record_and_its_next_state_reach_a_subscriber_once_each() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(page) = Page::new().await? else {
            return Ok(());
        };
        let Shop {
            severity,
            monitor,
            status_page,
            acknowledged,
            ongoing,
            ..
        } = page.seed().await?;
        let incident = json!({
            "title": "Checkout is down",
            "incidentSeverityId": severity,
            "monitors": [{ "_id": monitor }],
        });
        let incident = page.create("Incident", incident, json!({})).await?;
        let episode = json!({
            "title": "Checkout outage",
            "incidentSeverityId": severity,
            "isVisibleOnStatusPage": true,
            "shouldStatusPageSubscribersBeNotifiedOnEpisodeCreated": true,
        });
        let members = json!({ "incidentIdsToAdd": [incident] });
        let episode = page.create("IncidentEpisode", episode, members).await?;
        let event = json!({
            "title": "New database",
            "startsAt": Utc::now() + Duration::hours(1),
            "endsAt": Utc::now() + Duration::hours(2),
            "monitors": [{ "_id": monitor }],
            "statusPages": [{ "_id": status_page }],
            "shouldStatusPageSubscribersBeNotifiedOnEventCreated": true,
        });
        let event = page
            .create("ScheduledMaintenance", event, json!({}))
            .await?;
        assert_eq!(
            page.told().await?,
            [
                "IncidentCreated",
                "EpisodeCreated",
                "ScheduledMaintenanceCreated"
            ]
        );
        assert_eq!(page.told().await?, Vec::<String>::new());

        for (timeline, record, state) in [
            (
                "IncidentStateTimeline",
                json!({ "incidentId": incident, "incidentStateId": acknowledged }),
                "IncidentStateChanged",
            ),
            (
                "IncidentEpisodeStateTimeline",
                json!({ "incidentEpisodeId": episode, "incidentStateId": acknowledged }),
                "EpisodeStateChanged",
            ),
            (
                "ScheduledMaintenanceStateTimeline",
                json!({ "scheduledMaintenanceId": event, "scheduledMaintenanceStateId": ongoing }),
                "ScheduledMaintenanceStateChanged",
            ),
        ] {
            let mut moved = record;
            moved["shouldStatusPageSubscribersBeNotified"] = json!(true);
            page.create(timeline, moved, json!({})).await?;
            assert_eq!(page.told().await?, [state]);
            assert_eq!(page.told().await?, Vec::<String>::new());
        }
        Ok(())
    })
}

/// Of each incident of an episode whether it is private and whether status pages may show it, and what subscribers are told.
type PrivateCase = (&'static [(bool, bool)], &'static [&'static str]);

/// An episode reaches the subscribers of a status page through an incident in it that is not
/// private, also when that one is hidden from status pages. One that holds only private incidents
/// is the project's own.
#[test]
fn a_private_incident_brings_no_episode_to_subscribers() -> TestResult {
    on_a_deep_stack(|| async {
        let Some(page) = Page::new().await? else {
            return Ok(());
        };
        let shop = page.seed().await?;
        // Of each incident: whether it is private, and whether status pages may show it.
        let cases: [PrivateCase; 2] = [
            (&[(true, true)], &[]),
            (
                &[(true, true), (false, false)],
                &["EpisodeCreated", "EpisodeStateChanged"],
            ),
        ];
        for (incidents, told) in cases {
            let mut members = Vec::new();
            for (is_private, is_visible) in incidents {
                let incident = json!({
                    "title": "Checkout is down",
                    "incidentSeverityId": shop.severity,
                    "monitors": [{ "_id": shop.monitor }],
                    "isPrivate": is_private,
                    "isVisibleOnStatusPage": is_visible,
                });
                members.push(page.create("Incident", incident, json!({})).await?);
            }
            let episode = json!({
                "title": "Private incident on Checkout",
                "incidentSeverityId": shop.severity,
                "isVisibleOnStatusPage": true,
                "shouldStatusPageSubscribersBeNotifiedOnEpisodeCreated": true,
            });
            let members = json!({ "incidentIdsToAdd": members });
            let episode = page.create("IncidentEpisode", episode, members).await?;
            let mut sent = page.told().await?;
            let moved = json!({
                "incidentEpisodeId": episode,
                "incidentStateId": shop.acknowledged,
                "shouldStatusPageSubscribersBeNotified": true,
            });
            let timeline = "IncidentEpisodeStateTimeline";
            page.create(timeline, moved, json!({})).await?;
            sent.extend(page.told().await?);
            // Its incidents have messages of their own.
            sent.retain(|kind| kind.starts_with("Episode"));
            assert_eq!(sent, told, "{incidents:?}");
        }
        Ok(())
    })
}
