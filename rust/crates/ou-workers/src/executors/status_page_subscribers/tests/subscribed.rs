//! A project with a monitor on one status page, and two subscribers of the page: one whose webhook
//! keeps what it is sent, and one with an email address.

use super::*;
use crate::test_helpers::CapturedEmails;
use ou_testkit::TestPgDatabase;
use std::error::Error;

pub(super) type TestResult<T = ()> = Result<T, Box<dyn Error>>;

pub(super) struct Subscribed {
    db: Arc<TestPgDatabase>,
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
    /// The address of the webhook.
    pub(super) hook: String,
    posted: Arc<TokioMutex<Vec<Value>>>,
}

impl Subscribed {
    pub(super) async fn new() -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        Self::in_database(Arc::new(db), pool).await.map(Some)
    }

    /// Another project of the same server.
    pub(super) async fn neighbour(&self) -> TestResult<Self> {
        Self::in_database(Arc::clone(&self.db), self.pool.clone()).await
    }

    async fn in_database(db: Arc<TestPgDatabase>, pool: PgPool) -> TestResult<Self> {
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
            db,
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
        Ok(subscribed)
    }

    /// The same, on a server with these settings too.
    pub(super) fn with_settings(mut self, settings: &[(&str, &str)]) -> Self {
        let mut env = EnvSource::clone(&self.deps.env);
        for (name, value) in settings {
            env.set(*name, *value);
        }
        self.deps.env = Arc::new(env);
        self
    }

    /// The same, with `subscribers` webhooks at `address`, each at a path of its own from `/0`
    /// on, in place of the two subscribers.
    pub(super) async fn with_webhooks(self, address: &str, subscribers: usize) -> TestResult<Self> {
        sqlx::query(r#"DELETE FROM "StatusPageSubscriber" WHERE "projectId" = $1"#)
            .bind(self.project)
            .execute(&self.pool)
            .await?;
        for number in 0..subscribers {
            let webhook = json!({ "subscriberWebhook": format!("{address}/{number}") });
            self.subscriber(webhook, true).await?;
        }
        Ok(self)
    }

    /// A subscriber with the webhook, added by the project's team or by a visitor of the page.
    pub(super) async fn webhook_added_by_team(&self, is_added_by_team: bool) -> TestResult<Uuid> {
        let hook = json!({ "subscriberWebhook": self.hook });
        self.subscriber(hook, is_added_by_team).await
    }

    /// A subscriber of the page who gave the columns of `address`.
    pub(super) async fn subscriber(
        &self,
        address: Value,
        is_added_by_team: bool,
    ) -> TestResult<Uuid> {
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

    /// A subscriber whose address in `column` runs `sql` when a message comes, and takes the
    /// message when the answer is yes.
    pub(super) async fn subscriber_that_asks(&self, column: &str, sql: String) -> TestResult {
        let pool = self.pool.clone();
        let ask = move || async move {
            let answer = sqlx::query_scalar(sqlx::AssertSqlSafe(sql));
            match answer.fetch_optional(&pool).await {
                Ok(Some(true)) => StatusCode::OK,
                _ => StatusCode::BAD_REQUEST,
            }
        };
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = format!("http://{}/ask", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, Router::new().fallback(ask)).await;
        });
        self.subscriber(json!({ column: address }), true).await?;
        Ok(())
    }

    /// A row of the project. Subscribers were told that there is a new incident, episode, event or
    /// announcement, unless `value` says otherwise.
    pub(super) async fn row(&self, table: &str, value: Value) -> TestResult<Uuid> {
        let of_new_record = SubscriberNotificationJobKind::ALL
            .into_iter()
            .find(|kind| kind.is_of_new_record() && kind.meta().table == table);
        let value = match of_new_record {
            Some(kind) => merged(json!({ kind.meta().status_col: "Success" }), value),
            None => value,
        };
        let id = seed_row(&self.pool, &self.project.to_string(), table, value).await?;
        Ok(id.parse()?)
    }

    /// A row that says no more than which two rows belong together.
    pub(super) async fn link(&self, table: &str, value: Value) -> TestResult {
        seed_row(&self.pool, &self.project.to_string(), table, value).await?;
        Ok(())
    }

    /// An incident on the monitor, shown on the page, with `with` on top.
    pub(super) async fn incident(&self, with: Value) -> TestResult<Uuid> {
        let id = self.incident_on_no_monitor(with).await?;
        let on = json!({ "incidentId": id, "monitorId": self.monitor });
        self.link("IncidentMonitor", on).await?;
        Ok(id)
    }

    /// A maintenance event on the monitor and the page that begins in an hour, with `with` on
    /// top.
    pub(super) async fn maintenance(&self, with: Value) -> TestResult<Uuid> {
        let state = json!({ "name": "Scheduled", "color": "#2563eb", "order": 1, "isScheduledState": true });
        let state = self.row("ScheduledMaintenanceState", state).await?;
        let event = json!({
            "title": "New database",
            "description": "It is faster.",
            "currentScheduledMaintenanceStateId": state,
            "startsAt": Utc::now() + ChronoDuration::hours(1),
            "endsAt": Utc::now() + ChronoDuration::hours(2),
            "isVisibleOnStatusPage": true,
        });
        let id = self
            .row("ScheduledMaintenance", merged(event, with))
            .await?;
        let on = json!({ "scheduledMaintenanceId": id, "monitorId": self.monitor });
        self.link("ScheduledMaintenanceMonitor", on).await?;
        let on = json!({ "scheduledMaintenanceId": id, "statusPageId": self.page });
        self.link("ScheduledMaintenanceStatusPage", on).await?;
        Ok(id)
    }

    /// An announcement on the page, with `with` on top.
    pub(super) async fn announcement(&self, with: Value) -> TestResult<Uuid> {
        let announcement = json!({
            "title": "We have moved",
            "description": "Our new address is on the website.",
            "showAnnouncementAt": Utc::now() - ChronoDuration::minutes(1),
        });
        let announcement = merged(announcement, with);
        let id = self.row("StatusPageAnnouncement", announcement).await?;
        let on = json!({ "announcementId": id, "statusPageId": self.page });
        self.link("AnnouncementStatusPage", on).await?;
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
        Ok(self.webhooks().await)
    }

    /// What the webhook was sent since the last time.
    pub(super) async fn webhooks(&self) -> Vec<Value> {
        std::mem::take(&mut *self.posted.lock().await)
    }

    /// Who was sent an email since the last time, and its subject.
    pub(super) async fn emailed(&self) -> Vec<(String, String)> {
        let emails = std::mem::take(&mut *self.emails.lock().await);
        emails
            .into_iter()
            .map(|(to, subject, _)| (to, subject))
            .collect()
    }

    /// What the entries of a feed say, and what stands beside them, the oldest first.
    pub(super) async fn feed(&self, table: &str) -> TestResult<Vec<(String, String)>> {
        let sql = format!(
            r#"SELECT "feedInfoInMarkdown", COALESCE("moreInformationInMarkdown", '')
               FROM "{table}" ORDER BY "createdAt""#
        );
        let entries = sqlx::query_as(sqlx::AssertSqlSafe(sql));
        Ok(entries.fetch_all(&self.pool).await?)
    }

    /// Takes the one entry of a feed: what it says, what stands beside it, and its colour.
    pub(super) async fn only_entry(&self, table: &str) -> TestResult<(String, String, String)> {
        let sql = format!(
            r#"DELETE FROM "{table}"
               RETURNING "feedInfoInMarkdown", COALESCE("moreInformationInMarkdown", ''),
                         "displayColor""#
        );
        let taken = sqlx::query_as(sqlx::AssertSqlSafe(sql));
        let mut taken = taken.fetch_all(&self.pool).await?;
        match (taken.pop(), taken.is_empty()) {
            (Some(entry), true) => Ok(entry),
            (entry, _) => Err(format!("{table}: {entry:?} is not the only entry").into()),
        }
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

/// The columns of a row that the job of `kind` sends next.
pub(super) fn waiting(kind: SubscriberNotificationJobKind) -> Value {
    let meta = kind.meta();
    let mut columns = Map::from_iter([(meta.status_col.to_string(), json!("Pending"))]);
    columns.extend(
        meta.should_notify_col
            .map(|name| (name.to_string(), json!(true))),
    );
    Value::Object(columns)
}

/// `row` with the columns of `with` on top.
pub(super) fn merged(mut row: Value, with: Value) -> Value {
    if let (Some(row), Value::Object(with)) = (row.as_object_mut(), with) {
        row.extend(with);
    }
    row
}
