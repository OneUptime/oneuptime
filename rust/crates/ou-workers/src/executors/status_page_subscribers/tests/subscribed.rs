//! A project with a monitor on one status page, and two subscribers of the page: one whose webhook
//! keeps what it is sent, and one with an email address.

use super::*;
use crate::test_helpers::CapturedEmails;
use ou_testkit::TestPgDatabase;
use std::error::Error;

pub(super) type TestResult<T = ()> = Result<T, Box<dyn Error>>;

pub(super) struct Subscribed {
    _db: TestPgDatabase,
    pub(super) pool: PgPool,
    pub(super) deps: ExecutorDeps,
    pub(super) project: Uuid,
    pub(super) page: Uuid,
    pub(super) monitor: Uuid,
    /// `(to, subject, HTML)` of every email.
    pub(super) emails: CapturedEmails,
    severity: String,
    /// The state an incident begins in.
    pub(super) state: Uuid,
    hook: String,
    posted: Arc<TokioMutex<Vec<Value>>>,
}

impl Subscribed {
    pub(super) async fn new() -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let posted = Arc::new(TokioMutex::new(Vec::new()));
        let keep = |AxumState(posted): AxumState<Arc<TokioMutex<Vec<Value>>>>,
                    Json(body): Json<Value>| async move {
            posted.lock().await.push(body);
            StatusCode::OK
        };
        let app = Router::new()
            .route("/hook", post(keep))
            .with_state(Arc::clone(&posted));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let hook = format!("http://{}/hook", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let project = seed_row(&pool, "", "Project", json!({ "name": "Shop" })).await?;
        let row = |table: &'static str, value: Value| seed_row(&pool, &project, table, value);
        let operational = json!({ "name": "Operational", "color": "#10b981", "priority": 1, "isOperationalState": true });
        let operational = row("MonitorStatus", operational).await?;
        let monitor = json!({ "name": "Checkout", "monitorType": "Website", "currentMonitorStatusId": operational });
        let monitor = row("Monitor", monitor).await?;
        let page = json!({
            "name": "Shop status",
            "isPublicStatusPage": true,
            "sendSubscriberNotifications": true,
            "enableEmailSubscribers": true,
            "enableWebhookSubscribers": true,
        });
        let page = row("StatusPage", page).await?;
        let resource = json!({ "statusPageId": page, "monitorId": monitor, "displayName": "Checkout", "order": 1 });
        row("StatusPageResource", resource).await?;
        let severity = json!({ "name": "Major", "color": "#dc2626", "order": 1 });
        let severity = row("IncidentSeverity", severity).await?;
        let state =
            json!({ "name": "Identified", "color": "#f59e0b", "order": 1, "isCreatedState": true });
        let state = row("IncidentState", state).await?;

        let (mail, emails) = capture_mail_service(&pool, false);
        let mut env = EnvSource::new();
        env.set("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1");
        let mut deps = test_deps(pool.clone()).with_mail_service(mail);
        deps.env = Arc::new(env);
        let subscribed = Self {
            _db: db,
            deps,
            project: project.parse()?,
            page: page.parse()?,
            monitor: monitor.parse()?,
            emails,
            severity,
            state: state.parse()?,
            hook,
            posted,
            pool,
        };
        subscribed.webhook_added_by_team(true).await?;
        let reader = json!({ "subscriberEmail": "reader@example.com" });
        subscribed.subscriber(reader, true).await?;
        Ok(Some(subscribed))
    }

    /// A subscriber with the webhook, added by the project's team or by a visitor of the page.
    pub(super) async fn webhook_added_by_team(&self, is_added_by_team: bool) -> TestResult<Uuid> {
        let hook = json!({ "subscriberWebhook": self.hook });
        self.subscriber(hook, is_added_by_team).await
    }

    async fn subscriber(&self, address: Value, is_added_by_team: bool) -> TestResult<Uuid> {
        let subscriber = json!({
            "statusPageId": self.page,
            "isAddedByTeam": is_added_by_team,
            "isSubscribedToAllResources": true,
            "isSubscribedToAllEventTypes": true,
            "isSubscriptionConfirmed": true,
        });
        self.row("StatusPageSubscriber", merged(subscriber, address))
            .await
    }

    /// A row of the project.
    pub(super) async fn row(&self, table: &str, value: Value) -> TestResult<Uuid> {
        let id = seed_row(&self.pool, &self.project.to_string(), table, value).await?;
        Ok(id.parse()?)
    }

    /// An incident on the monitor, shown on the page, with `with` on top.
    pub(super) async fn incident(&self, with: Value) -> TestResult<Uuid> {
        let id = self.incident_on_no_monitor(with).await?;
        sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
            .bind(id)
            .bind(self.monitor)
            .execute(&self.pool)
            .await?;
        Ok(id)
    }

    pub(super) async fn incident_on_no_monitor(&self, with: Value) -> TestResult<Uuid> {
        let incident = json!({
            "title": "Checkout is down",
            "description": "Orders fail.",
            "incidentNumber": 7,
            "incidentSeverityId": self.severity,
            "currentIncidentStateId": self.state,
            "isVisibleOnStatusPage": true,
        });
        self.row("Incident", merged(incident, with)).await
    }

    /// Runs the job of `kind`, and takes what the webhook was sent since the last time.
    pub(super) async fn told_by(
        &self,
        kind: SubscriberNotificationJobKind,
    ) -> TestResult<Vec<Value>> {
        run_subscriber_notification_job(&self.deps, &JobDeadline::none(), kind).await?;
        Ok(std::mem::take(&mut *self.posted.lock().await))
    }

    /// Who was sent an email since the last time, and its subject.
    pub(super) async fn emailed(&self) -> Vec<(String, String)> {
        let emails = std::mem::take(&mut *self.emails.lock().await);
        emails
            .into_iter()
            .map(|(to, subject, _)| (to, subject))
            .collect()
    }

    /// How the message of `kind` about the row `id` ended, and why.
    pub(super) async fn ended(
        &self,
        kind: SubscriberNotificationJobKind,
        id: Uuid,
    ) -> TestResult<(String, Option<String>)> {
        let meta = kind.meta();
        let sql = format!(
            r#"SELECT "{}"::text, "{}" FROM "{}" WHERE "_id" = $1"#,
            meta.status_col, meta.msg_col, meta.table,
        );
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_one(&self.pool)
            .await?)
    }
}

/// `row` with the columns of `with` on top.
pub(super) fn merged(mut row: Value, with: Value) -> Value {
    if let (Some(row), Value::Object(with)) = (row.as_object_mut(), with) {
        row.extend(with);
    }
    row
}
