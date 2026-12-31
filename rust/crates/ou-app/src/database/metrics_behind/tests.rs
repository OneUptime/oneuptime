use super::super::analytics_sink::{
    INCIDENT_COUNT, INCIDENT_POSTMORTEM_TIME, INCIDENT_SEVERITY_CHANGE, INCIDENT_TIME_IN_STATE,
    INCIDENT_TIME_TO_RCA, INCIDENT_TTR,
};
use super::*;
use crate::written_behind::{register_executors, WrittenBehind};
use ou_cache::CacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{ChParamType, ClickHouseConfig, ClickHouseError, QuerySettings, Statement};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{find_table, InteractionProps, PgHookRegistry, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::escalation::TriggeredRecordKind;
use ou_domain_incidents::hooks::{
    register_model_hooks, FormFollowUpStateChangeNotifier, FormFollowUpStateChangeRelay,
    IncidentsHookDeps,
};
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::paging_feed::PagingFeed;
use ou_domain_incidents::pg::PgOnCallStore;
use ou_domain_incidents::state::OnCallStore;
use ou_model_hooks::DashboardUrl;
use ou_notifications::workspace_bot_posts::PostBlock;
use ou_telemetry::metric_catalog::{
    fence_key, METRIC_TYPE_CATALOG_GENERATION_NAMESPACE, METRIC_TYPE_FENCE_NAMESPACE,
};
use ou_testkit::{TestClickHouseDatabase, TestPgDatabase};
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::workspace_summary::{
    build_summary_blocks, format_duration, items, SummaryContent, SummaryFilters, SummaryKind,
};
use ou_workflow::{BaseModelStore, PgBaseModelStore, RunPrincipal};
use serde_json::{json, Map, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The metric of the measurement [`Setup::measure`] adds.
const WAITED: &str = "oneuptime.test.waited";

/// A way to the test's ClickHouse that can be held: it then hangs, as a server does that takes
/// connections and requests and answers nothing.
struct Gate {
    url: String,
    is_open: watch::Sender<bool>,
    /// Whether nothing is there to connect to.
    is_gone: watch::Sender<bool>,
    serving: tokio::task::JoinHandle<()>,
}

impl Drop for Gate {
    fn drop(&mut self) {
        self.serving.abort();
    }
}

impl Gate {
    async fn to(server: &str) -> TestResult<Self> {
        let server = server.trim_start_matches("http://").to_string();
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let is_open = watch::Sender::new(true);
        let opened = is_open.subscribe();
        let is_gone = watch::Sender::new(false);
        let gone = is_gone.subscribe();
        let serving = tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                if *gone.borrow() {
                    continue;
                }
                tokio::spawn(pass_on(client, server.clone(), opened.clone()));
            }
        });
        Ok(Self {
            url,
            is_open,
            is_gone,
            serving,
        })
    }

    fn close(&self) {
        self.is_open.send_replace(false);
    }

    fn open(&self) {
        self.is_open.send_replace(true);
    }
}

/// Passes on what `client` sends while the gate is open, and every answer.
async fn pass_on(client: TcpStream, server: String, mut is_open: watch::Receiver<bool>) {
    let Ok(server) = TcpStream::connect(server).await else {
        return;
    };
    let (mut from_client, mut to_client) = client.into_split();
    let (mut from_server, mut to_server) = server.into_split();
    let answers = tokio::io::copy(&mut from_server, &mut to_client);
    let requests = async {
        let mut chunk = [0_u8; 16 * 1024];
        while let Ok(read) = from_client.read(&mut chunk).await {
            if read == 0 || is_open.wait_for(|is_open| *is_open).await.is_err() {
                return;
            }
            if to_server.write_all(&chunk[..read]).await.is_err() {
                return;
            }
        }
    };
    tokio::select! {
        _ = answers => {}
        () = requests => {}
    }
}

#[derive(Debug, Default)]
struct RecordingFormFollowUpNotifier {
    events: Mutex<Vec<(String, String, String, String)>>,
}

#[async_trait]
impl FormFollowUpStateChangeNotifier for RecordingFormFollowUpNotifier {
    async fn notify_state_change(
        &self,
        project_id: &str,
        record_type: &str,
        record_id: &str,
        state_id: &str,
    ) {
        self.events.lock().push((
            project_id.to_owned(),
            record_type.to_owned(),
            record_id.to_owned(),
            state_id.to_owned(),
        ));
    }
}

/// A project with its incidents' states and severities, and a service whose hooks write the
/// metrics through a gate.
struct Setup {
    pool: PgPool,
    _database: TestPgDatabase,
    _analytics: TestClickHouseDatabase,
    /// Straight to ClickHouse.
    clickhouse: ClickHouseClient,
    /// To ClickHouse through the gate.
    through_gate: ClickHouseClient,
    valkey: Option<Arc<ValkeyCacheBackend>>,
    gate: Gate,
    metrics: MetricsBehind,
    service: Arc<PgService>,
    follow_ups: Arc<RecordingFormFollowUpNotifier>,
    project: Uuid,
    created: Uuid,
    resolved: Uuid,
    severities: [Uuid; 2],
}

async fn set_up(request_timeout: Duration) -> TestResult<Option<Setup>> {
    let Some((database, pool)) = fresh_pool().await? else {
        return Ok(None);
    };
    let tables = ["MutableMetricItem", "MonitorLogV4", "MetricItemV3"];
    let Some((analytics, clickhouse)) = fresh_clickhouse_tables(&tables).await? else {
        return Ok(None);
    };
    let gate = Gate::to(&analytics.server().base_url).await?;
    let mut config = ClickHouseConfig::new(gate.url.clone());
    config.database = analytics.database().to_string();
    config.username = analytics.server().username.clone();
    config.password = analytics.server().password.clone();
    config.request_timeout = request_timeout;
    let valkey = match ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? {
        Some(url) => Some(Arc::new(ValkeyCacheBackend::connect(&url).await?)),
        None => None,
    };
    let through_gate = ClickHouseClient::new(config)?;
    let metrics = MetricsBehind::new(pool.clone(), through_gate.clone(), valkey.clone());

    let [project, created, resolved, minor, major] = std::array::from_fn(|_| Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Metrics', $2)"#,
    )
    .bind(project)
    .bind(format!("metrics-{}", project.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ($1, 1, $3, 'Investigating', 'investigating', '#ef4444', 1, true, false),
                  ($2, 1, $3, 'Resolved', 'resolved', '#22c55e', 2, false, true)"#,
    )
    .bind(created)
    .bind(resolved)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $3, 'Sev 2', 'sev-2', '#f59e0b', 2),
                  ($2, 1, $3, 'Sev 1', 'sev-1', '#dc2626', 1)"#,
    )
    .bind(minor)
    .bind(major)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentMeasurement" ("_id", "version", "projectId", "name", "key", "unit", "metricName", "startAnchorType", "endAnchorType", "endIncidentStateRole", "endStateOccurrence")
           VALUES ($1, 1, $2, 'Open for', 'open-for', 'minutes', 'oneuptime.incident.open-for', 'Created At', 'State Role Entered', 'Resolved', 'First')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .execute(&pool)
    .await?;

    let form_relay = FormFollowUpStateChangeRelay::new();
    let follow_ups = Arc::new(RecordingFormFollowUpNotifier::default());
    form_relay.fill(Arc::clone(&follow_ups) as Arc<dyn FormFollowUpStateChangeNotifier>);
    let deps = IncidentsHookDeps::new(false)
        .with_postgres(pool.clone())
        .with_measurement_and_analytics_sink(Arc::new(metrics.clone()))
        .with_form_follow_up_state_changes(form_relay);
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks, &deps)?;
    let config = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    let service = Arc::new(PgService::new(executor, config));
    metrics.set_service(&service);
    Ok(Some(Setup {
        pool,
        _database: database,
        clickhouse,
        through_gate,
        _analytics: analytics,
        valkey,
        gate,
        metrics,
        service,
        follow_ups,
        project,
        created,
        resolved,
        severities: [minor, major],
    }))
}

fn row(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

impl Setup {
    async fn create(&self, table: &str, data: Value) -> TestResult<Uuid> {
        let table = find_table(table).ok_or("the table is missing")?;
        let props = InteractionProps::root();
        let created = self
            .service
            .create(table, row(data), &props, Vec::new())
            .await?;
        let id = created.record.get("_id").and_then(Value::as_str);
        Ok(Uuid::parse_str(id.ok_or("a record has no id")?)?)
    }

    async fn open_incident(&self) -> TestResult<Uuid> {
        let incident = json!({
            "projectId": self.project,
            "title": "Checkout down",
            "currentIncidentStateId": self.created,
            "incidentSeverityId": self.severities[0],
        });
        self.create("Incident", incident).await
    }

    /// Gives the project states and a severity for its alerts, and opens one.
    async fn open_alert(&self) -> TestResult<Uuid> {
        let (project, severity) = (self.project, self.severities[0]);
        let (created, resolved) = (self.created, self.resolved);
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r##"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isResolvedState")
                VALUES ('{created}', 1, '{project}', 'Created', '#ef4444', 1, true, false),
                       ('{resolved}', 1, '{project}', 'Resolved', '#22c55e', 2, false, true);
                INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
                VALUES ('{severity}', 1, '{project}', 'High', 'high', '#f59e0b', 1);"##
        )))
        .execute(&self.pool)
        .await?;
        let alert = json!({
            "projectId": project,
            "title": "Queue grows",
            "currentAlertStateId": created,
            "alertSeverityId": severity,
        });
        self.create("Alert", alert).await
    }

    /// Has the project measure how long each record of `table` waited, from `start` to `end`.
    async fn measure(&self, table: &str, start: &str, end: &str) -> TestResult {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}Measurement" ("version", "projectId", "name", "key", "metricName", "startAnchorType", "endAnchorType")
               VALUES (1, $1, 'Waited', 'waited', $2, $3, $4)"#
        )))
        .bind(self.project)
        .bind(WAITED)
        .bind(start)
        .bind(end)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// What the record's page says of how long it waited, with the seconds, and when that was
    /// worked out.
    async fn waited(
        &self,
        table: &str,
        record: Uuid,
    ) -> TestResult<(String, Option<i32>, DateTime<Utc>)> {
        let of = format!("{}{}", table[..1].to_lowercase(), &table[1..]);
        Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT v."status", v."valueInSeconds", v."computedAt"
               FROM "{table}MeasurementValue" v
               JOIN "{table}Measurement" m ON m."_id" = v."{of}MeasurementId"
               WHERE v."{of}Id" = $1 AND m."key" = 'waited'"#
        )))
        .bind(record)
        .fetch_one(&self.pool)
        .await?)
    }

    /// When the record of `table` was created, and when it was changed last.
    async fn moments(&self, table: &str, record: Uuid) -> TestResult<[DateTime<Utc>; 2]> {
        let (created_at, updated_at) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT "createdAt", "updatedAt" FROM "{table}" WHERE "_id" = $1"#
        )))
        .bind(record)
        .fetch_one(&self.pool)
        .await?;
        Ok([created_at, updated_at])
    }

    /// The store the server's pages are kept in.
    fn pages(&self) -> PgOnCallStore {
        let service = Arc::clone(&self.service);
        let feed = PagingFeed::new(self.pool.clone(), service, DashboardUrl::default());
        PgOnCallStore::new(self.pool.clone(), String::new(), None).with_paging_feed(feed)
    }

    async fn resolve(&self, incident: Uuid) -> TestResult {
        let resolved = json!({
            "projectId": self.project,
            "incidentId": incident,
            "incidentStateId": self.resolved,
            "startsAt": (Utc::now() + chrono::Duration::seconds(60)).to_rfc3339(),
        });
        self.create("IncidentStateTimeline", resolved).await?;
        Ok(())
    }

    async fn change(&self, incident: Uuid, change: Value) -> TestResult {
        let table = find_table("Incident").ok_or("the table is missing")?;
        let query = row(json!({ "_id": incident }));
        self.service
            .update_one_by(table, query, row(change), &InteractionProps::root())
            .await?;
        Ok(())
    }

    /// Gives `incident` its other severity.
    async fn worsen(&self, incident: Uuid) -> TestResult {
        let severity = json!({ "incidentSeverityId": self.severities[1] });
        self.change(incident, severity).await
    }

    async fn open_worsen_and_resolve(&self) -> TestResult<Uuid> {
        let incident = self.open_incident().await?;
        self.worsen(incident).await?;
        self.resolve(incident).await?;
        Ok(incident)
    }

    async fn delete(&self, incident: Uuid) -> TestResult {
        let table = find_table("Incident").ok_or("the table is missing")?;
        self.service
            .delete_one_by_id(table, incident, false, &InteractionProps::root())
            .await?;
        Ok(())
    }

    /// The attributes of each point that counts for `record`, by the name of its metric.
    async fn told_of(&self, record: Uuid) -> TestResult<Vec<(String, Vec<String>)>> {
        let sql = format!(
            "SELECT name, arraySort(mapKeys(attributes)) AS told
             FROM (SELECT name, argMax(attributes, version) AS attributes,
                          argMax(isDeleted, version) AS isDeleted
                   FROM MutableMetricItem WHERE primaryEntityId = '{record}'
                   GROUP BY name, metricPointId)
             WHERE NOT isDeleted ORDER BY name"
        );
        let points: Vec<(String, Vec<String>)> = self
            .clickhouse
            .query_json_rows::<Value>(&sql)
            .await?
            .into_iter()
            .map(|point| {
                let name = point["name"].as_str().unwrap_or_default().to_string();
                Ok((name, serde_json::from_value(point["told"].clone())?))
            })
            .collect::<Result<_, serde_json::Error>>()?;
        Ok(points)
    }

    async fn finished(&self) -> TestResult {
        Ok(tokio::time::timeout(Duration::from_secs(60), self.metrics.finish()).await?)
    }

    /// Whether ClickHouse has all of an incident that was opened, made worse and resolved, once each.
    async fn each_change_counts_once(&self, incident: Uuid) -> TestResult {
        assert_eq!(self.metrics.waiting(), 0);
        for metric in [
            INCIDENT_COUNT,
            INCIDENT_TTR,
            INCIDENT_TIME_IN_STATE,
            INCIDENT_SEVERITY_CHANGE,
        ] {
            assert_eq!(self.points(incident, metric).await?, 1, "{metric}");
        }
        Ok(())
    }

    /// How many points of `metric` count for `incident`.
    async fn points(&self, incident: Uuid, metric: &str) -> TestResult<u64> {
        let mut points = Statement::from_sql(
            "SELECT toUInt32(count()) AS points FROM (SELECT metricPointId, argMax(isDeleted, version) AS isDeleted FROM MutableMetricItem WHERE primaryEntityId = ",
        );
        points.push_param(ChParamType::String, incident.to_string());
        points.push_sql(" AND name = ");
        points.push_param(ChParamType::String, metric.to_string());
        points.push_sql(" GROUP BY metricPointId HAVING isDeleted = false)");
        let rows = self
            .clickhouse
            .query_statement_json_values(&points, &QuerySettings::default())
            .await?;
        let points = rows.first().and_then(|row| row.get("points"));
        Ok(points.and_then(Value::as_u64).ok_or("no count")?)
    }

    /// The mean of what `metric` measured, in minutes.
    async fn mean_minutes(&self, metric: &str) -> TestResult<i64> {
        let sql = format!(
            "SELECT toInt32(round(avg(value) / 60)) AS minutes
             FROM (SELECT argMax(value, version) AS value, argMax(isDeleted, version) AS isDeleted
                   FROM MutableMetricItem WHERE name = '{metric}'
                   GROUP BY primaryEntityId, metricPointId)
             WHERE NOT isDeleted"
        );
        let rows: Vec<Value> = self.clickhouse.query_json_rows(&sql).await?;
        let minutes = rows.first().and_then(|row| row.get("minutes"));
        Ok(minutes.and_then(Value::as_i64).ok_or("no mean")?)
    }

    /// What a summary of the last week says of the project's records of `kind`.
    async fn summary(&self, kind: SummaryKind) -> TestResult<String> {
        let now = Utc::now();
        let content = SummaryContent {
            kind,
            project_id: self.project,
            items: &[items::ALL.to_string()],
            filters: &SummaryFilters::default(),
            from: now - chrono::Duration::days(7),
            zone: Default::default(),
            dashboard_url: "https://oneuptime.example.com/dashboard",
        };
        let blocks = build_summary_blocks(&self.pool, &content, 7, now, "Weekly").await?;
        let said = blocks.into_iter().filter_map(|block| match block {
            PostBlock::Markdown(said) => Some(said),
            _ => None,
        });
        Ok(said.collect::<Vec<_>>().join("\n"))
    }

    async fn status_of_measurement(&self, incident: Uuid) -> TestResult<Vec<String>> {
        let statuses = sqlx::query_scalar(
            r#"SELECT "status" FROM "IncidentMeasurementValue"
               WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(incident)
        .fetch_all(&self.pool)
        .await?;
        Ok(statuses)
    }
}

#[tokio::test]
async fn the_metrics_of_an_incident_follow_its_changes_and_go_with_it() -> TestResult {
    let setup = ou_testkit::or_skip!(set_up(Duration::from_secs(30)).await?);
    let incident = setup.open_incident().await?;
    // The first state is no move of it, so nobody who followed a form is told.
    assert!(setup.follow_ups.events.lock().is_empty());
    setup.finished().await?;
    assert_eq!(setup.points(incident, INCIDENT_COUNT).await?, 1);
    assert_eq!(setup.points(incident, INCIDENT_TTR).await?, 0);

    setup.resolve(incident).await?;
    // They are told once all that the change sets off is done, behind its answer.
    on_their_way::finish().await;
    let told = setup.follow_ups.events.lock().clone();
    let (project, resolved) = (setup.project.to_string(), setup.resolved.to_string());
    let expected = (project, "Incident".into(), incident.to_string(), resolved);
    assert_eq!(told, [expected]);
    setup.finished().await?;
    assert_eq!(setup.points(incident, INCIDENT_TTR).await?, 1);
    assert_eq!(setup.points(incident, INCIDENT_TIME_IN_STATE).await?, 1);
    let open_for = "oneuptime.incident.open-for";
    assert_eq!(setup.points(incident, open_for).await?, 1);

    setup.worsen(incident).await?;
    setup.finished().await?;
    assert_eq!(setup.points(incident, INCIDENT_SEVERITY_CHANGE).await?, 1);

    // The time to its postmortem is one point, which goes when the postmortem is taken back.
    let posted_at = |minutes| Utc::now() + chrono::Duration::minutes(minutes);
    for (posted, points) in [
        (json!(posted_at(30)), 1),
        (json!(posted_at(40)), 1),
        (Value::Null, 0),
    ] {
        let posted = json!({ "postmortemPostedAt": posted });
        setup.change(incident, posted.clone()).await?;
        setup.finished().await?;
        let written = setup.points(incident, INCIDENT_POSTMORTEM_TIME).await?;
        assert_eq!(written, points, "{posted}");
    }

    setup.delete(incident).await?;
    setup.finished().await?;
    for metric in [
        INCIDENT_COUNT,
        INCIDENT_TTR,
        INCIDENT_SEVERITY_CHANGE,
        open_for,
    ] {
        assert_eq!(setup.points(incident, metric).await?, 0, "{metric}");
    }
    Ok(())
}

/// A chart is split and filtered by what the records it counts are labeled with (#17614).
#[tokio::test]
async fn each_metric_of_a_record_says_its_labels_and_custom_fields() -> TestResult {
    let setup = ou_testkit::or_skip!(set_up(Duration::from_secs(30)).await?);
    let project = setup.project;
    let incident = setup.open_incident().await?;
    let [alert, maintenance, owner, state, severity] = std::array::from_fn(|_| Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r##"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState")
            VALUES ('{state}', 1, '{project}', 'Created', '#ef4444', 1, true);
            INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
            VALUES ('{severity}', 1, '{project}', 'High', 'high', '#f59e0b', 1);
            INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "impactStartedAt")
            VALUES ('{alert}', 1, '{project}', 'Queue grows', '{state}', '{severity}', now() + interval '5 minutes');
            INSERT INTO "AlertMeasurement" ("version", "projectId", "name", "key", "metricName", "startAnchorType", "endAnchorType")
            VALUES (1, '{project}', 'Until impact', 'until-impact', 'oneuptime.alert.until-impact', 'Created At', 'Impact Started At');
            INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isScheduledState")
            VALUES ('{state}', 1, '{project}', 'Scheduled', 'scheduled', '#3b82f6', 1, true);
            INSERT INTO "ScheduledMaintenance" ("_id", "version", "projectId", "title", "slug", "currentScheduledMaintenanceStateId", "startsAt", "endsAt")
            VALUES ('{maintenance}', 1, '{project}', 'Upgrade', 'upgrade', '{state}', now(), now() + interval '1 hour');
            INSERT INTO "ScheduledMaintenanceMeasurement" ("version", "projectId", "name", "key", "metricName", "startAnchorType", "endAnchorType")
            VALUES (1, '{project}', 'Planned', 'planned', 'oneuptime.maintenance.planned', 'Scheduled Starts At', 'Scheduled Ends At');
            INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ('{owner}', 1, 'owner@example.com', 'owner');
            INSERT INTO "IncidentOwnerUser" ("version", "projectId", "userId", "incidentId")
            VALUES (1, '{project}', '{owner}', '{incident}');"##
    )))
    .execute(&setup.pool)
    .await?;
    for (table, record) in [
        ("Incident", incident),
        ("Alert", alert),
        ("ScheduledMaintenance", maintenance),
    ] {
        let of_record = format!("{}{}Id", table[..1].to_lowercase(), &table[1..]);
        let label = Uuid::new_v4();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r##"UPDATE "{table}" SET "customFields" = '{{ "Cost Center": 4200.0, "Regions": ["eu", "us"] }}'
                WHERE "_id" = '{record}';
                INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                VALUES ('{label}', 1, '{project}', 'Product: Checkout', '{label}', '#22c55e');
                INSERT INTO "{table}Label" ("{of_record}", "labelId") VALUES ('{record}', '{label}');"##
        )))
        .execute(&setup.pool)
        .await?;
    }
    // Each change of the incident has its metrics written again.
    setup.worsen(incident).await?;
    setup.resolve(incident).await?;
    setup.finished().await?;
    for (kind, id) in [
        (MeasuredRecordKind::Alert, alert),
        (MeasuredRecordKind::ScheduledMaintenance, maintenance),
    ] {
        let record = MeasuredRecordRef {
            kind,
            project_id: project,
            id,
        };
        let metrics = &setup.metrics.0.metrics;
        metrics.refresh(&setup.service, record).await?;
    }

    let said = |of: &str| {
        json!({
            "name": of, "product": "Checkout", "center": "4200", "regions": "eu, us",
        })
    };
    for (record, metrics) in [
        (
            incident,
            &[
                INCIDENT_COUNT,
                "oneuptime.incident.duration",
                "oneuptime.incident.open-for",
                INCIDENT_SEVERITY_CHANGE,
                INCIDENT_TIME_IN_STATE,
                "oneuptime.incident.time-to-acknowledge",
                INCIDENT_TTR,
            ][..],
        ),
        (
            alert,
            &["oneuptime.alert.count", "oneuptime.alert.until-impact"],
        ),
        (maintenance, &["oneuptime.maintenance.planned"]),
    ] {
        let sql = format!(
            "SELECT name, attributes['oneuptime.label.product'] AS product,
                    attributes['oneuptime.customField.cost_center'] AS center,
                    attributes['oneuptime.customField.regions'] AS regions
             FROM (SELECT name, argMax(attributes, version) AS attributes,
                          argMax(isDeleted, version) AS isDeleted
                   FROM MutableMetricItem WHERE primaryEntityId = '{record}'
                   GROUP BY name, metricPointId)
             WHERE NOT isDeleted ORDER BY name"
        );
        let points: Vec<Value> = setup.clickhouse.query_json_rows(&sql).await?;
        let expected: Vec<Value> = metrics.iter().map(|metric| said(metric)).collect();
        assert_eq!(points, expected);
    }
    // An owner is told by their name, never by their address.
    let owners = format!(
        "SELECT DISTINCT attributes['ownerUserIds'] AS owner, attributes['ownerUserNames'] AS called
         FROM MutableMetricItem WHERE name = '{INCIDENT_TTR}' AND primaryEntityId = '{incident}'"
    );
    let owners: Vec<Value> = setup.clickhouse.query_json_rows(&owners).await?;
    assert_eq!(owners, [json!({ "owner": owner, "called": "" })]);
    Ok(())
}

/// Whoever may read a project's metrics reads those of its private incidents and alerts, and may
/// not be allowed to read the records: they say what counts and times are read by, and no owner,
/// label or custom field. What a record had measured before it was made private is written again
/// that way, also the points that no refresh works out again (#18807).
#[tokio::test]
async fn the_metrics_of_a_private_record_say_none_of_its_fields() -> TestResult {
    let setup = ou_testkit::or_skip!(set_up(Duration::from_secs(30)).await?);
    let project = setup.project;
    let incident = setup.open_incident().await?;
    let [alert, state, severity, owner] = std::array::from_fn(|_| Uuid::new_v4());
    let records = [("Incident", incident), ("Alert", alert)];
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r##"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState")
            VALUES ('{state}', 1, '{project}', 'Created', '#ef4444', 1, true);
            INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
            VALUES ('{severity}', 1, '{project}', 'High', 'high', '#f59e0b', 1);
            INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId")
            VALUES ('{alert}', 1, '{project}', 'Queue grows', '{state}', '{severity}');
            INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ('{owner}', 1, 'owner@example.com', 'owner');
            INSERT INTO "IncidentOwnerUser" ("version", "projectId", "userId", "incidentId")
            VALUES (1, '{project}', '{owner}', '{incident}');"##
    )))
    .execute(&setup.pool)
    .await?;
    for (table, record) in records {
        let of_record = format!("{}{}Id", table[..1].to_lowercase(), &table[1..]);
        let label = Uuid::new_v4();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r##"UPDATE "{table}" SET "customFields" = '{{ "Cost Center": 4200.0 }}' WHERE "_id" = '{record}';
                INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                VALUES ('{label}', 1, '{project}', 'Product: Checkout', '{label}', '#22c55e');
                INSERT INTO "{table}Label" ("{of_record}", "labelId") VALUES ('{record}', '{label}');"##
        )))
        .execute(&setup.pool)
        .await?;
    }
    setup.worsen(incident).await?;
    setup.resolve(incident).await?;
    setup.finished().await?;

    let mut names_at_first = Vec::new();
    for (round, is_private) in [false, true, false].into_iter().enumerate() {
        for (table, record) in records {
            let of = find_table(table).ok_or("the table is missing")?;
            let written = row(json!({ "isPrivate": is_private }));
            let one = row(json!({ "_id": record }));
            let by = InteractionProps::root();
            setup.service.update_one_by(of, one, written, &by).await?;
        }
        setup.finished().await?;
        let mut names = Vec::new();
        for (table, record) in records {
            let severity = format!("{}SeverityName", table.to_lowercase());
            for (name, told) in setup.told_of(record).await? {
                assert!(told.contains(&severity), "{name}: {told:?}");
                if is_private {
                    let others: Vec<&String> = told
                        .iter()
                        .filter(|key| !ou_model_hooks::told_to_others::is_told_in_metrics(key))
                        .collect();
                    assert!(others.is_empty(), "{name}: {others:?}");
                } else if round == 0 || name != INCIDENT_SEVERITY_CHANGE {
                    for field in [
                        "oneuptime.label.product",
                        "oneuptime.customField.cost_center",
                    ] {
                        assert!(told.iter().any(|key| key == field), "{name}: {told:?}");
                    }
                }
                names.push(name);
            }
        }
        if round == 0 {
            // The last one is a measurement of the project's own.
            for name in [INCIDENT_SEVERITY_CHANGE, "oneuptime.incident.open-for"] {
                assert!(names.iter().any(|written| written == name), "{names:?}");
            }
            names_at_first = names;
        } else {
            assert_eq!(names, names_at_first, "it is measured as before");
        }
    }
    Ok(())
}

/// #17152: each metric was listed as if the server had no cache. So every process asked
/// PostgreSQL about it again, and the log said that the cache is not connected.
#[tokio::test]
async fn an_incidents_metrics_are_listed_once_for_every_server() -> TestResult {
    let setup = ou_testkit::or_skip!(set_up(Duration::from_secs(30)).await?);
    let valkey = ou_testkit::or_skip!(setup.valkey.clone());
    let incident = setup.open_incident().await?;
    setup.resolve(incident).await?;
    setup.finished().await?;
    let project = setup.project.to_string();
    for metric in [
        INCIDENT_COUNT,
        INCIDENT_TTR,
        INCIDENT_TIME_IN_STATE,
        "oneuptime.incident.open-for",
    ] {
        let claim = fence_key(&project, metric, &[]);
        let claim = format!("{METRIC_TYPE_FENCE_NAMESPACE}-{claim}");
        assert!(valkey.get(&claim).await?.is_some(), "{metric}");
    }
    // The other servers are told of the new metrics; the log complained when they could not be.
    let told = format!("{METRIC_TYPE_CATALOG_GENERATION_NAMESPACE}-{project}");
    assert!(valkey.get(&told).await?.is_some());
    Ok(())
}

/// How long an incident waited for the analysis of OneUptime AI (#17978): counted from its
/// creation, and only once the analysis is posted. The metric is listed as the others are.
#[tokio::test]
async fn an_analysis_is_measured_from_the_creation_of_its_incident() -> TestResult {
    let setup = ou_testkit::or_skip!(set_up(Duration::from_secs(30)).await?);
    let incident = setup.open_incident().await?;
    let table = find_table("Incident").ok_or("the table is missing")?;
    let query = row(json!({ "_id": incident }));
    let cause = row(json!({ "rootCause": "The disk of web-1 was full" }));
    setup
        .service
        .update_one_by(table, query, cause, &InteractionProps::root())
        .await?;
    setup.worsen(incident).await?;
    setup.finished().await?;
    assert_eq!(setup.points(incident, INCIDENT_TIME_TO_RCA).await?, 0);

    sqlx::query(
        r#"UPDATE "Incident" SET "createdAt" = now() - interval '10 minutes',
                  "declaredAt" = now() - interval '1 hour'
            WHERE "_id" = $1"#,
    )
    .bind(incident)
    .execute(&setup.pool)
    .await?;
    setup.metrics.incident_analysed(setup.project, incident);
    setup.finished().await?;
    let sql = format!(
        "SELECT (value >= 600 AND value < 660) AS counts, attributes['incidentId'] AS incident,
                attributes['aiInvestigated'] AS by_ai
           FROM MutableMetricItem
          WHERE name = '{INCIDENT_TIME_TO_RCA}' AND primaryEntityId = '{incident}'"
    );
    let points: Vec<Value> = setup.clickhouse.query_json_rows(&sql).await?;
    assert_eq!(
        points,
        [json!({ "counts": 1, "incident": incident, "by_ai": "true" })]
    );
    let listed: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "name", "description", "unit" FROM "MetricType"
            WHERE "projectId" = $1 AND "name" IN ($2, $3) ORDER BY "name""#,
    )
    .bind(setup.project)
    .bind(INCIDENT_SEVERITY_CHANGE)
    .bind(INCIDENT_TIME_TO_RCA)
    .fetch_all(&setup.pool)
    .await?;
    let [(severity, _, _), (waited, description, unit)] = &listed[..] else {
        return Err(format!("not both are listed: {listed:?}").into());
    };
    assert_eq!(severity, INCIDENT_SEVERITY_CHANGE);
    assert_eq!(waited, INCIDENT_TIME_TO_RCA);
    assert_eq!(
        description.as_deref(),
        Some("Time from incident creation to the AI investigation's posted root-cause analysis")
    );
    assert_eq!(unit.as_deref(), Some("seconds"));
    Ok(())
}

/// #18693: the summaries in Slack and Microsoft Teams count how soon incidents and alerts were
/// acknowledged and resolved as the metrics do, until a state started, also where it was entered
/// long after that, or after the next one.
#[tokio::test]
async fn a_summary_counts_the_times_that_the_metrics_count() -> TestResult {
    let setup = ou_testkit::or_skip!(set_up(Duration::from_secs(30)).await?);
    let (project, resolved) = (setup.project, setup.resolved);
    let acknowledged = Uuid::new_v4();
    // The tables keep whole milliseconds.
    let started = chrono::SubsecRound::trunc_subsecs(Utc::now(), 3) - chrono::Duration::hours(3);
    let at = |minutes| (started + chrono::Duration::minutes(minutes)).to_rfc3339();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r##"UPDATE "IncidentState" SET "order" = 3 WHERE "_id" = '{resolved}';
            INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isAcknowledgedState")
            VALUES ('{acknowledged}', 1, '{project}', 'Acknowledged', 'acknowledged', '#f59e0b', 2, true);"##
    )))
    .execute(&setup.pool)
    .await?;

    // One incident was over when it was declared.
    let incident = |state: Uuid| {
        json!({
            "projectId": project,
            "title": "Checkout down",
            "currentIncidentStateId": state,
            "incidentSeverityId": setup.severities[0],
            "declaredAt": at(0),
        })
    };
    setup.create("Incident", incident(resolved)).await?;
    let written_down = setup.create("Incident", incident(setup.created)).await?;
    for (state, minutes) in [(resolved, 100), (acknowledged, 20)] {
        let line = json!({
            "projectId": project,
            "incidentId": written_down,
            "incidentStateId": state,
            "startsAt": at(minutes),
        });
        setup.create("IncidentStateTimeline", line).await?;
    }
    // An alert is of the moment it is created.
    let alert = setup.open_alert().await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "Alert" SET "createdAt" = '{start}' WHERE "_id" = '{alert}';
           UPDATE "AlertStateTimeline" SET "startsAt" = '{start}' WHERE "alertId" = '{alert}';"#,
        start = at(0)
    )))
    .execute(&setup.pool)
    .await?;
    let line = json!({
        "projectId": project,
        "alertId": alert,
        "alertStateId": resolved,
        "startsAt": at(40),
    });
    setup.create("AlertStateTimeline", line).await?;
    setup.finished().await?;

    for (kind, metrics, means) in [
        (SummaryKind::Incident, "oneuptime.incident", [10, 50]),
        (SummaryKind::Alert, "oneuptime.alert", [40, 40]),
    ] {
        let said = setup.summary(kind).await?;
        for (mean, metric, minutes) in [
            (
                "MTTA (Mean Time to Acknowledge)",
                "time-to-acknowledge",
                means[0],
            ),
            ("MTTR (Mean Time to Resolve)", "time-to-resolve", means[1]),
        ] {
            let measured = setup.mean_minutes(&format!("{metrics}.{metric}")).await?;
            assert_eq!(measured, minutes, "{metrics}.{metric}");
            let line = format!("**{mean}:**  **{}**", format_duration(measured));
            assert!(said.contains(&line), "{line}\nis not in\n{said}");
        }
        let listed: &[&str] = match kind {
            SummaryKind::Incident => &[
                "Ack: **System** in \\< 1m  ·  Resolved: **System** in \\< 1m",
                "Ack: **System** in 20m  ·  Resolved: **System** in 1h 40m",
            ],
            _ => &["Ack: **System** in 40m  ·  Resolved: **System** in 40m"],
        };
        for line in listed {
            assert!(said.contains(line), "{line}\nis not in\n{said}");
        }
    }
    Ok(())
}

/// #20582: once the start of a state was corrected, the time the incident was in the state before
/// went on being the one until the start it had.
#[tokio::test]
async fn the_time_in_a_state_follows_the_corrected_start_of_the_next() -> TestResult {
    let setup = ou_testkit::or_skip!(set_up(Duration::from_secs(30)).await?);
    let started = chrono::SubsecRound::trunc_subsecs(Utc::now(), 3) - chrono::Duration::hours(1);
    let at = |minutes| (started + chrono::Duration::minutes(minutes)).to_rfc3339();
    let incident = json!({
        "projectId": setup.project,
        "title": "Checkout down",
        "currentIncidentStateId": setup.created,
        "incidentSeverityId": setup.severities[0],
        "declaredAt": at(0),
    });
    let incident = setup.create("Incident", incident).await?;
    let resolved = json!({
        "projectId": setup.project,
        "incidentId": incident,
        "incidentStateId": setup.resolved,
        "startsAt": at(29),
    });
    let line = setup.create("IncidentStateTimeline", resolved).await?;
    setup.finished().await?;
    assert_eq!(setup.mean_minutes(INCIDENT_TIME_IN_STATE).await?, 29);

    let timeline = find_table("IncidentStateTimeline").ok_or("the table is missing")?;
    let corrected = row(json!({ "startsAt": at(12) }));
    let root = InteractionProps::root();
    setup
        .service
        .update_one_by_id(timeline, line, corrected, None, &root)
        .await?;
    setup.finished().await?;
    assert_eq!(setup.mean_minutes(INCIDENT_TIME_IN_STATE).await?, 12);
    assert_eq!(setup.points(incident, INCIDENT_TIME_IN_STATE).await?, 1);
    Ok(())
}

/// #17211: nobody could open, acknowledge or resolve an incident while ClickHouse hung.
#[tokio::test]
async fn an_incident_is_opened_and_resolved_while_clickhouse_hangs() -> TestResult {
    // Who waits for ClickHouse here waits an hour, so that no slow machine is taken for one.
    let setup = ou_testkit::or_skip!(set_up(Duration::from_secs(3_600)).await?);
    setup.gate.close();
    let opened = setup.open_worsen_and_resolve();
    let incident = tokio::time::timeout(Duration::from_secs(120), opened).await??;
    // The record's page shows how long it was open at once.
    assert_eq!(setup.status_of_measurement(incident).await?, ["Recorded"]);
    assert!(setup.metrics.waiting() > 0);
    setup.gate.open();
    setup.finished().await?;
    setup.each_change_counts_once(incident).await
}

#[tokio::test]
async fn what_a_hanging_clickhouse_did_not_take_is_sent_again_and_counts_once() -> TestResult {
    // Each try gives up soon, so that several do while it hangs.
    let patience = Duration::from_secs(1);
    let setup = ou_testkit::or_skip!(set_up(patience).await?);
    setup.gate.close();
    let incident = setup.open_worsen_and_resolve().await?;
    tokio::time::sleep(3 * patience).await;
    assert!(setup.metrics.waiting() > 0);
    setup.gate.open();
    setup.finished().await?;
    setup.each_change_counts_once(incident).await
}

/// Another server may write an older state last: it has to see that, and write again.
#[tokio::test]
async fn the_metrics_of_an_older_state_do_not_stay() -> TestResult {
    let setup = ou_testkit::or_skip!(set_up(Duration::from_secs(30)).await?);
    let incident = setup.open_incident().await?;
    setup.finished().await?;

    // This server reads the open incident, and ClickHouse keeps it waiting.
    setup.gate.close();
    let record = super::incident(setup.project, incident);
    let shared = Arc::clone(&setup.metrics.0);
    let service = Arc::clone(&setup.service);
    let slow = tokio::spawn(async move { shared.metrics.refresh(&service, record).await });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!slow.is_finished());

    // Meanwhile another server resolves it. That one's metrics are not what this looks at.
    sqlx::query(
        r#"INSERT INTO "IncidentStateTimeline" ("_id", "version", "projectId", "incidentId", "incidentStateId", "startsAt")
           VALUES ($1, 1, $2, $3, $4, now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(setup.project)
    .bind(incident)
    .bind(setup.resolved)
    .execute(&setup.pool)
    .await?;
    setup.gate.open();
    tokio::time::timeout(Duration::from_secs(60), slow).await???;
    assert_eq!(setup.points(incident, INCIDENT_TTR).await?, 1);

    // One that is gone by then takes its metrics along.
    sqlx::query(r#"UPDATE "Incident" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(incident)
        .execute(&setup.pool)
        .await?;
    let metrics = &setup.metrics.0.metrics;
    metrics.refresh(&setup.service, record).await?;
    assert_eq!(setup.points(incident, INCIDENT_COUNT).await?, 0);
    assert_eq!(setup.points(incident, INCIDENT_TTR).await?, 0);
    Ok(())
}

/// Every record's state is read the same way.
#[tokio::test]
async fn a_change_of_any_measured_record_is_seen() -> TestResult {
    let setup = ou_testkit::or_skip!(set_up(Duration::from_secs(30)).await?);
    let metrics = &setup.metrics.0.metrics;
    for kind in [
        MeasuredRecordKind::Incident,
        MeasuredRecordKind::Alert,
        MeasuredRecordKind::ScheduledMaintenance,
    ] {
        let record = MeasuredRecordRef {
            kind,
            project_id: setup.project,
            id: Uuid::new_v4(),
        };
        // None is there, so there is nothing to work out and nothing left to delete.
        assert_eq!(metrics.stands_at(record).await?, None, "{kind:?}");
        metrics.refresh(&setup.service, record).await?;
    }
    let incident = setup.open_incident().await?;
    let record = super::incident(setup.project, incident);
    let opened = metrics.stands_at(record).await?;
    assert!(opened.is_some());
    assert_eq!(metrics.stands_at(record).await?, opened);
    // The first page about it is a change too, though nobody edited it.
    let (page, about) = (TriggeredRecordKind::Incident, incident.to_string());
    let pages = setup.pages();
    pages
        .record_first_paged_at(page, &about, Utc::now())
        .await?;
    let paged = metrics.stands_at(record).await?;
    assert_ne!(paged, opened);
    setup.resolve(incident).await?;
    assert_ne!(metrics.stands_at(record).await?, paged);
    Ok(())
}

/// #18131: what ends when somebody is first paged stayed "not recorded yet" until the record
/// changed for another reason.
#[tokio::test]
async fn a_measurement_ends_when_somebody_is_first_paged() -> TestResult {
    let setup = ou_testkit::or_skip!(set_up(Duration::from_secs(30)).await?);
    let pages = setup.pages();
    for (kind, table) in [
        (TriggeredRecordKind::Incident, "Incident"),
        (TriggeredRecordKind::Alert, "Alert"),
    ] {
        setup.measure(table, "Created At", "First Paged At").await?;
        let record = match kind {
            TriggeredRecordKind::Incident => setup.open_incident().await?,
            _ => setup.open_alert().await?,
        };
        assert_eq!(setup.waited(table, record).await?.0, "Pending", "{table}");
        let [created_at, updated_at] = setup.moments(table, record).await?;
        let mut first = None;
        for minutes in [5, 9] {
            let at = created_at + chrono::Duration::minutes(minutes);
            pages
                .record_first_paged_at(kind, &record.to_string(), at)
                .await?;
            on_their_way::finish().await;
            let (status, seconds, _) = setup.waited(table, record).await?;
            assert_eq!(
                (status.as_str(), seconds),
                ("Recorded", Some(300)),
                "{table}"
            );
            setup.finished().await?;
            assert_eq!(setup.points(record, WAITED).await?, 1, "{table}");
            // A later page has nothing worked out again.
            let (.., worked_out_at) = setup.waited(table, record).await?;
            assert_eq!(
                *first.get_or_insert(worked_out_at),
                worked_out_at,
                "{table}"
            );
        }
        let [_, updated_since] = setup.moments(table, record).await?;
        assert_eq!(updated_since, updated_at, "{table}");
    }
    Ok(())
}

/// #18131: an alert whose impact turned out to have started at another time kept what had been
/// measured from the time it had.
#[tokio::test]
async fn an_alert_is_measured_from_the_corrected_start_of_its_impact() -> TestResult {
    let setup = ou_testkit::or_skip!(set_up(Duration::from_secs(30)).await?);
    setup
        .measure("Alert", "Impact Started At", "Created At")
        .await?;
    let alert = setup.open_alert().await?;
    let [created_at, _] = setup.moments("Alert", alert).await?;
    let started = |minutes| {
        let started_at = created_at - chrono::Duration::minutes(minutes);
        row(json!({ "impactStartedAt": started_at }))
    };
    let measured = async |minutes: i32| {
        let (status, seconds, _) = setup.waited("Alert", alert).await?;
        assert_eq!((status.as_str(), seconds), ("Recorded", Some(minutes * 60)));
        TestResult::Ok(())
    };
    let alerts = find_table("Alert").ok_or("the table is missing")?;
    let root = InteractionProps::root();
    setup
        .service
        .update_one_by_id(alerts, alert, started(10), None, &root)
        .await?;
    measured(10).await?;

    // A workflow corrects it once the alert is resolved.
    let resolved = json!({
        "projectId": setup.project,
        "alertId": alert,
        "alertStateId": setup.resolved,
        "startsAt": (Utc::now() + chrono::Duration::seconds(60)).to_rfc3339(),
    });
    setup.create("AlertStateTimeline", resolved).await?;
    let steps = PgBaseModelStore::new(setup.pool.clone(), Arc::clone(&setup.service));
    let run = RunPrincipal {
        project_id: setup.project.to_string(),
        workflow_id: Uuid::new_v4().to_string(),
        workflow_name: Some("Correct the impact".to_string()),
        ..RunPrincipal::default()
    };
    let query = row(json!({ "_id": alert }));
    let changed = steps
        .update_many("Alert", &run, &query, &started(20), 0, 1)
        .await?;
    assert_eq!(changed, 1);
    measured(20).await?;
    setup.finished().await?;
    assert_eq!(setup.points(alert, WAITED).await?, 1);
    Ok(())
}

/// #17336: what ClickHouse had not taken when the server had to end was lost: the log rows of
/// the last checks, and what the reports count of an incident of that time. Another server
/// writes it once ClickHouse answers, each row once.
#[tokio::test]
async fn what_clickhouse_has_not_when_the_server_ends_is_written_by_another() -> TestResult {
    let setup = ou_testkit::or_skip!(set_up(Duration::from_secs(60)).await?);
    let stopping = WrittenBehind {
        clickhouse: setup.through_gate.clone().writing_behind(),
        metrics: Some(setup.metrics.clone()),
        arrivals: None,
        postgres: setup.pool.clone(),
    };
    setup.gate.is_gone.send_replace(true);
    for check in 0..100 {
        let row = json!({ "projectId": "p", "monitorId": check.to_string(), "logBody": "{}" });
        let rows = serde_json::to_vec(&row)?;
        stopping
            .clickhouse
            .insert_behind("MonitorLogV4", rows)
            .await?;
    }
    let metric = "oneuptime.monitor.is.online";
    let measured = json!({ "projectId": setup.project, "name": metric, "value": 1 });
    let measured = serde_json::to_vec(&measured)?;
    stopping
        .clickhouse
        .insert_behind("MetricItemV3", measured)
        .await?;
    let incident = setup.open_incident().await?;
    setup.resolve(incident).await?;
    let (budget, reserve) = (Duration::from_millis(300), Duration::from_secs(10));
    stopping.finish(budget, reserve).await;

    let mut jobs: Vec<Value> = sqlx::query_scalar(
        r#"SELECT "payload" FROM ou_jobs WHERE "payload"->>'jobName' LIKE 'Telemetry:Write%' ORDER BY "id""#,
    )
    .fetch_all(&setup.pool)
    .await?;
    assert_eq!(
        jobs.len(),
        3,
        "one for the metrics, one for the rows of each table: {jobs:?}"
    );
    // A change in words that this version does not know holds up none of the others.
    let mut lists = jobs
        .iter_mut()
        .filter_map(|job| job.pointer_mut("/data/changes")?.as_array_mut());
    let left = lists.next().ok_or("no job holds changes")?;
    let mut unknown = left[0].clone();
    unknown["what"] = json!({ "Postponed": {} });
    left.insert(0, unknown);
    // Monitors know that some of what they measured waits (#18654).
    let waiting = r#"SELECT count(*) FROM "ou_waiting_telemetry" WHERE "kind" = 'checks'"#;
    let waiting = async || {
        sqlx::query_scalar::<_, i64>(waiting)
            .fetch_one(&setup.pool)
            .await
    };
    assert_eq!(waiting().await?, 1);
    let through_gate = setup.through_gate.clone();
    let metrics = MetricsBehind::new(setup.pool.clone(), through_gate, setup.valkey.clone());
    metrics.set_service(&setup.service);
    let mut running = DomainExecutorRegistry::ported_only();
    let (postgres, clickhouse) = (setup.pool.clone(), setup.through_gate.clone());
    register_executors(&mut running, postgres, clickhouse, Some(metrics));
    let run = async |job: &Value| {
        let name = job["jobName"].as_str().unwrap_or_default();
        let mut known = running.extra_jobs().iter().copied();
        let spec = known.find(|spec| spec.name == name).ok_or("no such job")?;
        let ctx = WorkerJobContext::new(name, spec.queue, job.clone(), JobDeadline::new(None));
        running.resolve(spec).execute(spec, &ctx).await?;
        TestResult::Ok(())
    };
    for job in &jobs {
        let waits = run(job).await.err().ok_or("it did not wait")?;
        let waits = waits.to_string();
        assert_eq!(waits, "job waits for its turn: ClickHouse does not answer");
    }
    assert_eq!(waiting().await?, 1);

    setup.gate.is_gone.send_replace(false);
    for job in &jobs {
        run(job).await?;
    }
    let logs = "SELECT count(), uniqExact(monitorId) FROM MonitorLogV4";
    let logs = setup.clickhouse.execute(logs).await?;
    assert_eq!(logs.trim(), "100\t100");
    assert_eq!(waiting().await?, 0);
    assert_eq!(setup.points(incident, INCIDENT_COUNT).await?, 1);
    assert_eq!(setup.points(incident, INCIDENT_TTR).await?, 1);
    Ok(())
}

fn work(id: u128, what: What) -> Work {
    Work {
        record: super::incident(Uuid::nil(), Uuid::from_u128(id)),
        what,
        postgres_tries: 0,
    }
}

#[test]
fn a_record_waits_once_and_no_two_tasks_write_it() {
    let mut queue = Queue::default();
    assert!(queue.add(work(1, What::Refresh)));
    assert!(queue.add(work(1, What::Refresh)));
    assert!(queue.add(work(1, What::Tombstone)));
    assert!(queue.add(work(2, What::Refresh)));
    assert_eq!(queue.len(), 3);

    let taken = |queue: &mut Queue| {
        let work = queue.take()?;
        Some((work.record.id.as_u128(), work.what))
    };
    assert_eq!(taken(&mut queue), Some((1, What::Refresh)));
    // The first record is being written: the other goes first.
    assert_eq!(taken(&mut queue), Some((2, What::Refresh)));
    assert_eq!(taken(&mut queue), None);
    // What changes while it is written is written after.
    assert!(queue.add(work(1, What::Refresh)));
    assert_eq!(queue.len(), 4);
    queue.busy.clear();
    assert_eq!(taken(&mut queue), Some((1, What::Tombstone)));
    queue.busy.clear();
    assert_eq!(taken(&mut queue), Some((1, What::Refresh)));
    queue.busy.clear();
    assert_eq!((taken(&mut queue), queue.len()), (None, 0));
}

#[test]
fn the_queue_has_an_end() {
    let mut queue = Queue::default();
    for id in 0..MOST_WAITING as u128 {
        assert!(queue.add(work(id, What::Refresh)));
    }
    assert!(!queue.add(work(u128::MAX, What::Refresh)));
    // One that waits already needs no room, and one that was left out may come again.
    assert!(queue.add(work(0, What::Refresh)));
    assert!(queue.take().is_some());
    assert!(queue.add(work(u128::MAX, What::Refresh)));
}

#[test]
fn what_is_only_away_is_tried_again() {
    let refresh = work(1, What::Refresh);
    let away = MetricsError::ClickHouse(ClickHouseError::Timeout("60 s".into()));
    let refused = MetricsError::ClickHouse(ClickHouseError::BadQuery("no such column".into()));
    let postgres = MetricsError::Postgres(sqlx::Error::PoolTimedOut);
    let mut again = super::again(refresh, &away);
    for _ in 0..100 {
        again = again.and_then(|work| super::again(work, &away));
    }
    assert_eq!(again.map(|work| work.postgres_tries), Some(0));
    assert!(super::again(refresh, &refused).is_none());
    let tries = std::iter::successors(Some(refresh), |work| super::again(*work, &postgres));
    assert_eq!(tries.count(), MOST_POSTGRES_TRIES as usize);
}
