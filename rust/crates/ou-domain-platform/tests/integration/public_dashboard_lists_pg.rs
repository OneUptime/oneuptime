//! Live PostgreSQL tests of a public dashboard's list widgets (#15351):
//! `POST /api/dashboard/resource-list/:dashboardId/:resourceType`, Node's
//! `DashboardAPI.servePublicResourceList` and `PublicDashboardResourceListPolicy`.
//!
//! For each resource type a public dashboard lists: the widget's own records come back, with
//! exactly the fields it draws; a record of the project the widget's settings do not name is not
//! listed; another project's records never are; and a dashboard the link does not open to the
//! visitor refuses them.
use crate::common;
use crate::common::{send_json, TestResult};
use axum::http::{Method, StatusCode};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryOAuthProvider, PlatformConfig, PlatformDomainState,
    PlatformStore,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use uuid::Uuid;

struct Fixture {
    _db: ou_testkit::TestPgDatabase,
    pool: sqlx::PgPool,
    router: axum::Router,
    project: Uuid,
    other_project: Uuid,
}

impl Fixture {
    async fn new() -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let config = PlatformConfig::default();
        let pg_store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
        let state = Arc::new(PlatformDomainState::with_components(
            config,
            Arc::clone(&pg_store) as Arc<dyn PlatformStore>,
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
        ));
        let router = common::router(state);
        let fixture = Self {
            _db: db,
            pool,
            router,
            project: Uuid::new_v4(),
            other_project: Uuid::new_v4(),
        };
        for project in [fixture.project, fixture.other_project] {
            fixture
                .insert("Project", &[("_id", id(project)), ("name", json!("Acme"))])
                .await?;
        }
        Ok(Some(fixture))
    }

    /// Inserts a row of `table`, filling every other column the table requires with a value of
    /// its type: each test names what the widget reads.
    async fn insert(&self, table: &str, values: &[(&str, Value)]) -> TestResult<Uuid> {
        let columns: Vec<(String, String, bool, bool)> = sqlx::query_as(
            r#"SELECT column_name::text, udt_name::text, is_nullable = 'YES',
                      column_default IS NOT NULL
               FROM information_schema.columns
               WHERE table_schema = 'public' AND table_name = $1"#,
        )
        .bind(table)
        .fetch_all(&self.pool)
        .await?;
        let mut row: BTreeMap<String, Value> = values
            .iter()
            .map(|(column, value)| (column.to_string(), value.clone()))
            .collect();
        let row_id = match row.get("_id").and_then(Value::as_str) {
            Some(text) => Uuid::parse_str(text)?,
            None => {
                let new_id = Uuid::new_v4();
                row.insert("_id".to_string(), id(new_id));
                new_id
            }
        };
        for (name, udt, nullable, has_default) in &columns {
            if row.contains_key(name) || *nullable || *has_default {
                continue;
            }
            let filler = match udt.as_str() {
                "uuid" => id(Uuid::new_v4()),
                "bool" => json!(false),
                "int2" | "int4" | "int8" | "numeric" | "float4" | "float8" => json!(0),
                "timestamptz" | "timestamp" => json!("2026-01-01T00:00:00Z"),
                "jsonb" | "json" => json!({}),
                _ => json!(format!("{name}-{}", Uuid::new_v4().simple())),
            };
            row.insert(name.clone(), filler);
        }
        let mut names = Vec::new();
        let mut placeholders = Vec::new();
        let mut binds: Vec<Option<String>> = Vec::new();
        for (index, (name, value)) in row.iter().enumerate() {
            let udt = columns
                .iter()
                .find(|(column, ..)| column == name)
                .map(|(_, udt, ..)| udt.clone())
                .ok_or_else(|| format!("{table} has no column {name}"))?;
            names.push(format!("\"{name}\""));
            placeholders.push(format!("${}::text::{udt}", index + 1));
            binds.push(match value {
                Value::Null => None,
                Value::String(text) => Some(text.clone()),
                other => Some(other.to_string()),
            });
        }
        let sql = format!(
            "INSERT INTO \"{table}\" ({}) VALUES ({})",
            names.join(", "),
            placeholders.join(", ")
        );
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
        for bind in binds {
            query = query.bind(bind);
        }
        query.execute(&self.pool).await?;
        Ok(row_id)
    }

    async fn link(&self, table: &str, values: &[(&str, Value)]) -> TestResult {
        let names: Vec<String> = values.iter().map(|(n, _)| format!("\"{n}\"")).collect();
        let placeholders: Vec<String> = (1..=values.len()).map(|i| format!("${i}::uuid")).collect();
        let sql = format!(
            "INSERT INTO \"{table}\" ({}) VALUES ({})",
            names.join(", "),
            placeholders.join(", ")
        );
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
        for (_, value) in values {
            query = query.bind(Uuid::parse_str(value.as_str().unwrap_or_default())?);
        }
        query.execute(&self.pool).await?;
        Ok(())
    }

    async fn dashboard(&self, components: &[Value], extra: &[(&str, Value)]) -> TestResult<Uuid> {
        let mut values = vec![
            ("projectId", id(self.project)),
            ("name", json!("Public Board")),
            (
                "dashboardViewConfig",
                json!({ "_type": "DashboardViewConfig", "value": { "components": components } }),
            ),
            ("isPublicDashboard", json!(true)),
            ("isArchived", json!(false)),
        ];
        for (column, value) in extra {
            values.retain(|(c, _)| c != column);
            values.push((column, value.clone()));
        }
        self.insert("Dashboard", &values).await
    }

    async fn public_dashboard(&self, components: &[Value]) -> TestResult<Uuid> {
        self.dashboard(components, &[]).await
    }

    async fn list(
        &self,
        dashboard: Uuid,
        resource_type: &str,
        body: Value,
    ) -> TestResult<(StatusCode, Value)> {
        let response = send_json(
            &self.router,
            Method::POST,
            &format!("/api/dashboard/resource-list/{dashboard}/{resource_type}?limit=25&skip=0"),
            &[],
            &body,
        )
        .await?;
        Ok((response.status, response.json()?))
    }

    /// The widget on a dashboard that is not shared, one that asks its visitors to sign in, and
    /// one that lets in only an address the visitor is not at: each refuses its records.
    async fn assert_refused_where_the_link_does_not_let_in(
        &self,
        widget: &Value,
        resource_type: &str,
    ) -> TestResult {
        let body = json!({ "componentId": widget["componentId"] });
        for (extra, status) in [
            (
                vec![("isPublicDashboard", json!(false))],
                StatusCode::UNAUTHORIZED,
            ),
            (
                vec![("requireSignIn", json!(true))],
                StatusCode::UNAUTHORIZED,
            ),
            (
                vec![("ipWhitelist", json!("203.0.113.9"))],
                StatusCode::FORBIDDEN,
            ),
        ] {
            let dashboard = self.dashboard(std::slice::from_ref(widget), &extra).await?;
            let (answer, json) = self.list(dashboard, resource_type, body.clone()).await?;
            assert_eq!(answer, status, "{resource_type} {extra:?}: {json}");
            assert!(json.get("data").is_none(), "{resource_type}: {json}");
        }
        Ok(())
    }
}

fn id(value: Uuid) -> Value {
    Value::String(value.to_string())
}

fn widget(component_type: &str, arguments: Value) -> Value {
    json!({
        "componentId": Uuid::new_v4().to_string(),
        "componentType": component_type,
        "arguments": arguments,
    })
}

fn rows(body: &Value) -> Vec<Value> {
    body["data"].as_array().cloned().unwrap_or_default()
}

fn ids(body: &Value) -> Vec<String> {
    rows(body)
        .iter()
        .filter_map(|row| row["_id"].as_str().map(str::to_string))
        .collect()
}

fn keys(row: &Value) -> BTreeSet<String> {
    row.as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default()
}

fn key_set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|n| n.to_string()).collect()
}

/// One status of each kind a project keeps (states, severities, monitor statuses), at its place
/// in the project's list: a monitor status's place is its priority.
async fn ordered_status(
    fx: &Fixture,
    table: &str,
    project: Uuid,
    name: &str,
    order: i64,
    flags: &[(&str, Value)],
) -> TestResult<Uuid> {
    let place = if table == "MonitorStatus" {
        "priority"
    } else {
        "order"
    };
    let mut values = vec![
        ("projectId", id(project)),
        ("name", json!(name)),
        ("color", json!("#ef4444")),
        (place, json!(order)),
    ];
    for (column, value) in flags {
        values.retain(|(c, _)| c != column);
        values.push((column, value.clone()));
    }
    fx.insert(table, &values).await
}

#[tokio::test]
async fn incident_list_lists_the_public_incidents_its_settings_name() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    let created = ordered_status(
        &fx,
        "IncidentState",
        fx.project,
        "Created",
        1,
        &[("isCreatedState", json!(true))],
    )
    .await?;
    let acknowledged = ordered_status(
        &fx,
        "IncidentState",
        fx.project,
        "Acknowledged",
        2,
        &[("isAcknowledgedState", json!(true))],
    )
    .await?;
    let resolved = ordered_status(
        &fx,
        "IncidentState",
        fx.project,
        "Resolved",
        3,
        &[("isResolvedState", json!(true))],
    )
    .await?;
    // A state of the project's own after Resolved counts as resolved, flagged or not.
    let closed = ordered_status(&fx, "IncidentState", fx.project, "Closed", 4, &[]).await?;
    let critical = ordered_status(&fx, "IncidentSeverity", fx.project, "Critical", 1, &[]).await?;
    let minor = ordered_status(&fx, "IncidentSeverity", fx.project, "Minor", 2, &[]).await?;
    let other_state = ordered_status(
        &fx,
        "IncidentState",
        fx.other_project,
        "Created",
        1,
        &[("isCreatedState", json!(true))],
    )
    .await?;
    let other_severity = ordered_status(
        &fx,
        "IncidentSeverity",
        fx.other_project,
        "Critical",
        1,
        &[],
    )
    .await?;

    let incident =
        |project: Uuid, title: &str, state: Uuid, severity: Uuid, private: bool, at: &str| {
            vec![
                ("projectId", id(project)),
                ("title", json!(title)),
                ("currentIncidentStateId", id(state)),
                ("incidentSeverityId", id(severity)),
                ("isPrivate", json!(private)),
                ("createdAt", json!(at)),
            ]
        };
    let open_old = fx
        .insert(
            "Incident",
            &incident(
                fx.project,
                "Old outage",
                created,
                critical,
                false,
                "2026-03-01T00:00:00Z",
            ),
        )
        .await?;
    let open_new = fx
        .insert(
            "Incident",
            &incident(
                fx.project,
                "New outage",
                acknowledged,
                critical,
                false,
                "2026-03-02T00:00:00Z",
            ),
        )
        .await?;
    let _done = fx
        .insert(
            "Incident",
            &incident(
                fx.project,
                "Fixed",
                resolved,
                critical,
                false,
                "2026-03-03T00:00:00Z",
            ),
        )
        .await?;
    let _closed = fx
        .insert(
            "Incident",
            &incident(
                fx.project,
                "Closed",
                closed,
                critical,
                false,
                "2026-03-04T00:00:00Z",
            ),
        )
        .await?;
    let _minor = fx
        .insert(
            "Incident",
            &incident(
                fx.project,
                "Minor blip",
                created,
                minor,
                false,
                "2026-03-05T00:00:00Z",
            ),
        )
        .await?;
    let _private = fx
        .insert(
            "Incident",
            &incident(
                fx.project,
                "Private",
                created,
                critical,
                true,
                "2026-03-06T00:00:00Z",
            ),
        )
        .await?;
    let _foreign = fx
        .insert(
            "Incident",
            &incident(
                fx.other_project,
                "Elsewhere",
                other_state,
                other_severity,
                false,
                "2026-03-07T00:00:00Z",
            ),
        )
        .await?;

    let unresolved = widget(
        "IncidentList",
        json!({ "stateFilter": "unresolved", "severityIds": [critical.to_string()] }),
    );
    let resolved_list = widget("IncidentList", json!({ "stateFilter": "resolved" }));
    let acknowledged_list = widget("IncidentList", json!({ "stateFilter": "acknowledged" }));
    let dashboard = fx
        .public_dashboard(&[
            unresolved.clone(),
            resolved_list.clone(),
            acknowledged_list.clone(),
        ])
        .await?;

    let (status, body) = fx
        .list(dashboard, "incident", json!({ "componentId": unresolved["componentId"], "query": { "isPrivate": true }, "select": { "description": true } }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    // Newest first; the minor, resolved, private and foreign incidents are not listed.
    assert_eq!(ids(&body), vec![open_new.to_string(), open_old.to_string()]);
    assert_eq!(body["count"], 2);
    assert_eq!(body["skip"], 0);
    assert_eq!(body["limit"], 25);
    let row = &rows(&body)[0];
    assert_eq!(
        keys(row),
        key_set(&[
            "_id",
            "title",
            "createdAt",
            "currentIncidentState",
            "incidentSeverity"
        ])
    );
    assert_eq!(row["title"], "New outage");
    assert_eq!(row["createdAt"]["_type"], "DateTime");
    assert_eq!(row["currentIncidentState"]["name"], "Acknowledged");
    assert_eq!(row["currentIncidentState"]["color"]["_type"], "Color");
    assert_eq!(row["incidentSeverity"]["name"], "Critical");

    let (_, resolved_body) = fx
        .list(
            dashboard,
            "incident",
            json!({ "componentId": resolved_list["componentId"] }),
        )
        .await?;
    // Newest first: Closed counts as resolved, though no flag says so.
    let titles: Vec<String> = rows(&resolved_body)
        .iter()
        .filter_map(|r| r["title"].as_str().map(str::to_string))
        .collect();
    assert_eq!(titles, vec!["Closed".to_string(), "Fixed".to_string()]);

    let (_, acknowledged_body) = fx
        .list(
            dashboard,
            "incident",
            json!({ "componentId": acknowledged_list["componentId"] }),
        )
        .await?;
    assert_eq!(ids(&acknowledged_body), vec![open_new.to_string()]);

    // A viewer's sort by one of the widget's own columns, Z to A.
    let (_, by_title) = fx
        .list(
            dashboard,
            "incident",
            json!({ "componentId": resolved_list["componentId"], "widgetSort": "title:desc" }),
        )
        .await?;
    let titles: Vec<String> = rows(&by_title)
        .iter()
        .filter_map(|r| r["title"].as_str().map(str::to_string))
        .collect();
    assert_eq!(titles, vec!["Fixed".to_string(), "Closed".to_string()]);

    fx.assert_refused_where_the_link_does_not_let_in(&unresolved, "incident")
        .await
}

#[tokio::test]
async fn incident_list_reads_only_the_monitors_and_labels_it_names() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    let state = ordered_status(
        &fx,
        "IncidentState",
        fx.project,
        "Created",
        1,
        &[("isCreatedState", json!(true))],
    )
    .await?;
    let severity = ordered_status(&fx, "IncidentSeverity", fx.project, "Critical", 1, &[]).await?;
    let monitor_status = ordered_status(
        &fx,
        "MonitorStatus",
        fx.project,
        "Operational",
        1,
        &[("isOperationalState", json!(true))],
    )
    .await?;
    let monitor = fx
        .insert(
            "Monitor",
            &[
                ("projectId", id(fx.project)),
                ("name", json!("API")),
                ("currentMonitorStatusId", id(monitor_status)),
            ],
        )
        .await?;
    let label = fx
        .insert(
            "Label",
            &[
                ("projectId", id(fx.project)),
                ("name", json!("prod")),
                ("color", json!("#000000")),
            ],
        )
        .await?;
    let incident = |title: &str| {
        vec![
            ("projectId", id(fx.project)),
            ("title", json!(title)),
            ("currentIncidentStateId", id(state)),
            ("incidentSeverityId", id(severity)),
        ]
    };
    let on_monitor = fx.insert("Incident", &incident("On the API")).await?;
    let labelled = fx.insert("Incident", &incident("Labelled")).await?;
    let neither = fx.insert("Incident", &incident("Neither")).await?;
    fx.link(
        "IncidentMonitor",
        &[("incidentId", id(on_monitor)), ("monitorId", id(monitor))],
    )
    .await?;
    fx.link(
        "IncidentMonitor",
        &[("incidentId", id(labelled)), ("monitorId", id(monitor))],
    )
    .await?;
    fx.link(
        "IncidentLabel",
        &[("incidentId", id(labelled)), ("labelId", id(label))],
    )
    .await?;

    let by_monitor = widget(
        "IncidentList",
        json!({ "monitorIds": [monitor.to_string()] }),
    );
    let by_label = widget(
        "IncidentList",
        json!({ "labelIds": [{ "_type": "ObjectID", "value": label.to_string() }] }),
    );
    let dashboard = fx
        .public_dashboard(&[by_monitor.clone(), by_label.clone()])
        .await?;

    let (_, body) = fx
        .list(
            dashboard,
            "incident",
            json!({ "componentId": by_monitor["componentId"] }),
        )
        .await?;
    let listed: BTreeSet<String> = ids(&body).into_iter().collect();
    assert_eq!(
        listed,
        [on_monitor.to_string(), labelled.to_string()]
            .into_iter()
            .collect()
    );
    assert!(!listed.contains(&neither.to_string()));
    let (_, body) = fx
        .list(
            dashboard,
            "incident",
            json!({ "componentId": by_label["componentId"] }),
        )
        .await?;
    assert_eq!(ids(&body), vec![labelled.to_string()]);
    Ok(())
}

#[tokio::test]
async fn alert_list_lists_the_public_alerts_its_settings_name() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    let created = ordered_status(
        &fx,
        "AlertState",
        fx.project,
        "Created",
        1,
        &[("isCreatedState", json!(true))],
    )
    .await?;
    let resolved = ordered_status(
        &fx,
        "AlertState",
        fx.project,
        "Resolved",
        2,
        &[("isResolvedState", json!(true))],
    )
    .await?;
    let high = ordered_status(&fx, "AlertSeverity", fx.project, "High", 1, &[]).await?;
    let other_state = ordered_status(
        &fx,
        "AlertState",
        fx.other_project,
        "Created",
        1,
        &[("isCreatedState", json!(true))],
    )
    .await?;
    let other_severity =
        ordered_status(&fx, "AlertSeverity", fx.other_project, "High", 1, &[]).await?;
    let alert = |project: Uuid, title: &str, state: Uuid, severity: Uuid, private: bool| {
        vec![
            ("projectId", id(project)),
            ("title", json!(title)),
            ("currentAlertStateId", id(state)),
            ("alertSeverityId", id(severity)),
            ("isPrivate", json!(private)),
        ]
    };
    let open = fx
        .insert(
            "Alert",
            &alert(fx.project, "Disk full", created, high, false),
        )
        .await?;
    let _done = fx
        .insert("Alert", &alert(fx.project, "Done", resolved, high, false))
        .await?;
    let _private = fx
        .insert("Alert", &alert(fx.project, "Private", created, high, true))
        .await?;
    let _foreign = fx
        .insert(
            "Alert",
            &alert(
                fx.other_project,
                "Elsewhere",
                other_state,
                other_severity,
                false,
            ),
        )
        .await?;
    let list = widget("AlertList", json!({ "stateFilter": "unresolved" }));
    let dashboard = fx.public_dashboard(std::slice::from_ref(&list)).await?;

    // The one alert list on the board needs no componentId.
    let (status, body) = fx.list(dashboard, "alert", json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), vec![open.to_string()]);
    assert_eq!(
        keys(&rows(&body)[0]),
        key_set(&[
            "_id",
            "title",
            "createdAt",
            "currentAlertState",
            "alertSeverity"
        ])
    );
    fx.assert_refused_where_the_link_does_not_let_in(&list, "alert")
        .await
}

#[tokio::test]
async fn monitor_list_lists_its_monitors_worst_first_when_asked() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    let operational = ordered_status(
        &fx,
        "MonitorStatus",
        fx.project,
        "Operational",
        1,
        &[("isOperationalState", json!(true)), ("priority", json!(1))],
    )
    .await?;
    let offline = ordered_status(
        &fx,
        "MonitorStatus",
        fx.project,
        "Offline",
        2,
        &[
            ("isOperationalState", json!(false)),
            ("isOfflineState", json!(true)),
            ("priority", json!(3)),
        ],
    )
    .await?;
    let degraded = ordered_status(
        &fx,
        "MonitorStatus",
        fx.project,
        "Degraded",
        3,
        &[("isOperationalState", json!(false)), ("priority", json!(2))],
    )
    .await?;
    let other_status = ordered_status(
        &fx,
        "MonitorStatus",
        fx.other_project,
        "Offline",
        1,
        &[("isOperationalState", json!(false)), ("priority", json!(3))],
    )
    .await?;
    let label = fx
        .insert(
            "Label",
            &[
                ("projectId", id(fx.project)),
                ("name", json!("prod")),
                ("color", json!("#000000")),
            ],
        )
        .await?;
    let monitor = |project: Uuid, name: &str, status: Uuid, extra: Vec<(&'static str, Value)>| {
        let mut values = vec![
            ("projectId", id(project)),
            ("name", json!(name)),
            ("monitorType", json!("Website")),
            ("currentMonitorStatusId", id(status)),
            ("isArchived", json!(false)),
            ("disableActiveMonitoring", json!(false)),
        ];
        for (column, value) in extra {
            values.retain(|(c, _)| *c != column);
            values.push((column, value));
        }
        values
    };
    let api = fx
        .insert("Monitor", &monitor(fx.project, "API", operational, vec![]))
        .await?;
    let db = fx
        .insert("Monitor", &monitor(fx.project, "DB", offline, vec![]))
        .await?;
    let cache = fx
        .insert("Monitor", &monitor(fx.project, "Cache", degraded, vec![]))
        .await?;
    let off = fx
        .insert(
            "Monitor",
            &monitor(
                fx.project,
                "Batch",
                offline,
                vec![("disableActiveMonitoring", json!(true))],
            ),
        )
        .await?;
    let _archived = fx
        .insert(
            "Monitor",
            &monitor(
                fx.project,
                "Old",
                offline,
                vec![("isArchived", json!(true))],
            ),
        )
        .await?;
    let _unlabelled_ping = fx
        .insert(
            "Monitor",
            &monitor(
                fx.project,
                "Ping",
                offline,
                vec![("monitorType", json!("Ping"))],
            ),
        )
        .await?;
    let _foreign = fx
        .insert(
            "Monitor",
            &monitor(fx.other_project, "Elsewhere", other_status, vec![]),
        )
        .await?;
    for monitor_id in [api, db, cache, off] {
        fx.link(
            "MonitorLabel",
            &[("monitorId", id(monitor_id)), ("labelId", id(label))],
        )
        .await?;
    }

    let list = widget(
        "MonitorList",
        json!({ "monitorTypes": ["Website"], "labelIds": [label.to_string()], "sort": "name:asc" }),
    );
    let down = widget("MonitorList", json!({ "statusFilter": "non-operational" }));
    let dashboard = fx.public_dashboard(&[list.clone(), down.clone()]).await?;

    let (status, body) = fx
        .list(
            dashboard,
            "monitor",
            json!({ "componentId": list["componentId"] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    // By name, as the widget's own sort says; never the archived, Ping or foreign monitors.
    assert_eq!(
        ids(&body),
        vec![
            api.to_string(),
            off.to_string(),
            cache.to_string(),
            db.to_string()
        ]
    );
    let row = &rows(&body)[0];
    assert_eq!(
        keys(row),
        key_set(&[
            "_id",
            "name",
            "isArchived",
            "disableActiveMonitoring",
            "disableActiveMonitoringBecauseOfManualIncident",
            "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
            "isNoProbeEnabledOnThisMonitor",
            "isAllProbesDisconnectedFromThisMonitor",
            "monitorType",
            "firstMeasuredAt",
            "createdAt",
            "monitoringInterval",
            "currentMonitorStatus",
        ])
    );
    assert_eq!(row["currentMonitorStatus"]["priority"], 1);

    // Worst first: a higher priority is worse, and a monitor whose monitoring is off comes
    // after every monitor that is checked.
    let (_, worst) = fx
        .list(
            dashboard,
            "monitor",
            json!({ "componentId": list["componentId"], "widgetSort": "status:desc" }),
        )
        .await?;
    assert_eq!(
        ids(&worst),
        vec![
            db.to_string(),
            cache.to_string(),
            api.to_string(),
            off.to_string()
        ]
    );

    // Non-operational lists only the checked monitors in a status that is not operational.
    let (_, down_body) = fx
        .list(
            dashboard,
            "monitor",
            json!({ "componentId": down["componentId"] }),
        )
        .await?;
    let listed: BTreeSet<String> = ids(&down_body).into_iter().collect();
    assert!(listed.contains(&db.to_string()) && listed.contains(&cache.to_string()));
    assert!(!listed.contains(&off.to_string()) && !listed.contains(&api.to_string()));
    fx.assert_refused_where_the_link_does_not_let_in(&list, "monitor")
        .await
}

/// #16498: a widget that follows a monitor says its status while it is down. The visitor learns
/// that status and its color, and nothing else of the monitor. Of one that is up, and of one that
/// is archived, turned off, deleted or another project's, they learn nothing at all: the widget
/// shows its own value.
#[tokio::test]
async fn a_widget_reads_the_status_of_the_monitor_it_follows_while_it_is_down() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    let status = async |project: Uuid, name: &str, order: i64, is_operational: bool| {
        let flags = [("isOperationalState", json!(is_operational))];
        ordered_status(&fx, "MonitorStatus", project, name, order, &flags).await
    };
    let operational = status(fx.project, "Operational", 1, true).await?;
    let offline = status(fx.project, "Offline", 2, false).await?;
    let elsewhere_offline = status(fx.other_project, "Offline", 1, false).await?;
    let monitor = async |project: Uuid, status: Uuid, changed: Option<(&'static str, Value)>| {
        let mut values = vec![
            ("projectId", id(project)),
            ("name", json!("Uplink of a customer")),
            ("currentMonitorStatusId", id(status)),
            ("isArchived", json!(false)),
            ("disableActiveMonitoring", json!(false)),
        ];
        if let Some((column, value)) = changed {
            values.retain(|(name, _)| *name != column);
            values.push((column, value));
        }
        fx.insert("Monitor", &values).await
    };
    let down = monitor(fx.project, offline, None).await?;
    let nothing_to_say = [
        ("up", monitor(fx.project, operational, None).await?),
        (
            "archived",
            monitor(fx.project, offline, Some(("isArchived", json!(true)))).await?,
        ),
        (
            "turned off",
            monitor(
                fx.project,
                offline,
                Some(("disableActiveMonitoring", json!(true))),
            )
            .await?,
        ),
        (
            "deleted",
            monitor(
                fx.project,
                offline,
                Some(("deletedAt", json!("2026-12-01T00:00:00Z"))),
            )
            .await?,
        ),
        (
            "of another project",
            monitor(fx.other_project, elsewhere_offline, None).await?,
        ),
        ("never there", Uuid::new_v4()),
    ];
    let offline_alone = json!([{
        "currentMonitorStatus": {
            "_id": offline.to_string(),
            "name": "Offline",
            "color": { "_type": "Color", "value": "#ef4444" },
        },
    }]);

    for component_type in ["Value", "DataSourceValue", "Chart", "DataSourceChart"] {
        // Read from the project's metrics, or the page draws no data source widget.
        let follows = |monitor: Uuid| {
            let query = json!({ "dataSourceId": "oneuptime-metrics", "query": "if_util" });
            let arguments = json!({
                "statusMonitorId": monitor.to_string(), "query": query, "queries": [query],
            });
            widget(component_type, arguments)
        };
        let says = async |follows: &Value, asked: Value| {
            let dashboard = fx.public_dashboard(std::slice::from_ref(follows)).await?;
            let mut body = json!({ "componentId": follows["componentId"] });
            if let (Some(body), Some(asked)) = (body.as_object_mut(), asked.as_object()) {
                body.extend(asked.clone());
            }
            let (answer, body) = fx.list(dashboard, "monitor-status", body).await?;
            assert_eq!(answer, StatusCode::OK, "{component_type}: {body}");
            TestResult::Ok(body)
        };
        let answer = says(&follows(down), json!({})).await?;
        assert_eq!(answer["data"], offline_alone, "{component_type}");
        assert_eq!(answer["count"], 1);

        for (what, followed) in &nothing_to_say {
            let follows = follows(*followed);
            let answer = says(&follows, json!({})).await?;
            assert_eq!(answer["data"], json!([]), "{component_type}: {what}");
            // An id in the request reaches no monitor, and says of none whether it is there.
            for named in [down, Uuid::new_v4()] {
                let asked = json!({
                    "query": { "_id": named.to_string() },
                    "select": { "_id": true, "name": true, "projectId": true },
                    "statusMonitorId": named.to_string(),
                    "monitorId": named.to_string(),
                });
                assert_eq!(says(&follows, asked).await?, answer, "{what}");
            }
        }
    }

    let follows = widget("Value", json!({ "statusMonitorId": down.to_string() }));
    let follows_none = widget("Value", json!({ "statusMonitorId": "" }));
    let dashboard = fx
        .public_dashboard(&[follows.clone(), follows_none.clone()])
        .await?;
    // It is the status alone: the widget lists no monitors, and another widget has none to say.
    for (resource_type, asking, message) in [
        (
            "monitor",
            &follows,
            "This resource is not part of this dashboard.",
        ),
        (
            "monitor-status",
            &follows_none,
            "This dashboard widget follows no monitor.",
        ),
    ] {
        let body = json!({
            "componentId": asking["componentId"], "query": { "_id": down.to_string() },
        });
        let (answer, json) = fx.list(dashboard, resource_type, body).await?;
        assert_eq!(answer, StatusCode::BAD_REQUEST, "{resource_type}: {json}");
        assert_eq!(json["message"], message);
    }
    // The page is told which widget follows a monitor, and not which monitor.
    for page in ["view-config", "overview"] {
        let uri = format!("/api/dashboard/{page}/{dashboard}");
        let answer = send_json(&fx.router, Method::POST, &uri, &[], &json!({})).await?;
        assert_eq!(answer.status, StatusCode::OK, "{page}");
        let body = answer.json()?;
        let followed = |index: usize| {
            body.pointer(&format!(
                "/dashboardViewConfig/components/{index}/arguments/statusMonitorId"
            ))
            .cloned()
        };
        assert_eq!(followed(0), Some(json!("followed")), "{page}");
        assert_eq!(followed(1), Some(Value::Null), "{page}");
        assert!(!body.to_string().contains(&down.to_string()), "{page}");
    }
    fx.assert_refused_where_the_link_does_not_let_in(&follows, "monitor-status")
        .await
}

#[tokio::test]
async fn monitor_list_label_variable_narrows_within_the_widget_labels() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    let status = ordered_status(
        &fx,
        "MonitorStatus",
        fx.project,
        "Operational",
        1,
        &[("isOperationalState", json!(true))],
    )
    .await?;
    let mut labels = Vec::new();
    for name in ["team-a", "eu", "us"] {
        labels.push(
            fx.insert(
                "Label",
                &[
                    ("projectId", id(fx.project)),
                    ("name", json!(name)),
                    ("color", json!("#000000")),
                ],
            )
            .await?,
        );
    }
    let (team, region_eu, region_us) = (labels[0], labels[1], labels[2]);
    let mut monitors = Vec::new();
    for name in ["team-a eu", "team-a us", "other eu"] {
        monitors.push(
            fx.insert(
                "Monitor",
                &[
                    ("projectId", id(fx.project)),
                    ("name", json!(name)),
                    ("currentMonitorStatusId", id(status)),
                    ("isArchived", json!(false)),
                ],
            )
            .await?,
        );
    }
    let (team_eu, team_us, other_eu) = (monitors[0], monitors[1], monitors[2]);
    for (monitor_id, label_id) in [
        (team_eu, team),
        (team_eu, region_eu),
        (team_us, team),
        (team_us, region_us),
        (other_eu, region_eu),
    ] {
        fx.link(
            "MonitorLabel",
            &[("monitorId", id(monitor_id)), ("labelId", id(label_id))],
        )
        .await?;
    }
    let list = widget(
        "MonitorList",
        json!({ "labelIds": [team.to_string()], "labelVariableId": "region" }),
    );
    let variables = json!([{
        "id": "region", "name": "region", "type": "Project Labels", "isMultiSelect": true,
        "labelOptions": [
            { "label": "EU", "value": region_eu.to_string() },
            { "label": "US", "value": region_us.to_string() },
        ],
    }]);
    let dashboard = fx
        .insert(
            "Dashboard",
            &[
                ("projectId", id(fx.project)),
                ("name", json!("Labels")),
                (
                    "dashboardViewConfig",
                    json!({ "components": [list.clone()], "variables": variables }),
                ),
                ("isPublicDashboard", json!(true)),
            ],
        )
        .await?;
    // EU picked: the widget's team-a monitors in the EU, never another team's EU monitor.
    let (status_code, body) = fx
        .list(dashboard, "monitor", json!({
            "componentId": list["componentId"],
            "variables": [{ "id": "region", "selectedValue": null, "selectedValues": [region_eu.to_string()] }],
        }))
        .await?;
    assert_eq!(status_code, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), vec![team_eu.to_string()]);
    // All: the widget's own labels.
    let (_, all) = fx
        .list(dashboard, "monitor", json!({ "componentId": list["componentId"], "variables": [{ "id": "region", "selectedValues": [] }] }))
        .await?;
    let listed: BTreeSet<String> = ids(&all).into_iter().collect();
    assert_eq!(
        listed,
        [team_eu.to_string(), team_us.to_string()]
            .into_iter()
            .collect()
    );
    // A label the variable does not offer is refused, never listed.
    let (refused, refusal) = fx
        .list(dashboard, "monitor", json!({ "componentId": list["componentId"], "variables": [{ "id": "region", "selectedValues": [team.to_string()] }] }))
        .await?;
    assert_eq!(refused, StatusCode::BAD_REQUEST);
    assert_eq!(
        refusal["message"],
        "Choose up to 100 labels offered by this dashboard variable, or select All."
    );
    Ok(())
}

#[tokio::test]
async fn network_map_lists_its_sites_and_one_sentinel() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    let down = ordered_status(
        &fx,
        "MonitorStatus",
        fx.project,
        "Offline",
        1,
        &[
            ("isOperationalState", json!(false)),
            ("isOfflineState", json!(true)),
        ],
    )
    .await?;
    let up = ordered_status(
        &fx,
        "MonitorStatus",
        fx.project,
        "Operational",
        2,
        &[("isOperationalState", json!(true))],
    )
    .await?;
    let site_type = fx
        .insert(
            "NetworkSiteType",
            &[("projectId", id(fx.project)), ("name", json!("Office"))],
        )
        .await?;
    let other_type = fx
        .insert(
            "NetworkSiteType",
            &[
                ("projectId", id(fx.other_project)),
                ("name", json!("Office")),
            ],
        )
        .await?;
    let site = |project: Uuid, name: &str, status: Uuid, site_type: Uuid| {
        vec![
            ("projectId", id(project)),
            ("name", json!(name)),
            ("currentMonitorStatusId", id(status)),
            ("networkSiteTypeId", id(site_type)),
            ("latitude", json!(52.5)),
            ("longitude", json!(13.4)),
        ]
    };
    let berlin = fx
        .insert("NetworkSite", &site(fx.project, "Berlin", down, site_type))
        .await?;
    let amsterdam = fx
        .insert(
            "NetworkSite",
            &site(fx.project, "Amsterdam", down, site_type),
        )
        .await?;
    let _paris = fx
        .insert("NetworkSite", &site(fx.project, "Paris", up, site_type))
        .await?;
    let _foreign = fx
        .insert(
            "NetworkSite",
            &site(fx.other_project, "Elsewhere", down, other_type),
        )
        .await?;
    let map = widget(
        "NetworkMap",
        json!({ "statusFilter": "down", "maxSites": 1 }),
    );
    let dashboard = fx.public_dashboard(std::slice::from_ref(&map)).await?;
    let (status, body) = fx
        .list(
            dashboard,
            "network-site",
            json!({ "componentId": map["componentId"] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    // By name, one site and the sentinel row that says the map is capped.
    assert_eq!(ids(&body), vec![amsterdam.to_string(), berlin.to_string()]);
    let row = &rows(&body)[0];
    assert_eq!(
        keys(row),
        key_set(&[
            "_id",
            "name",
            "networkSiteType",
            "latitude",
            "longitude",
            "currentMonitorStatus"
        ])
    );
    assert_eq!(row["networkSiteType"]["name"], "Office");
    // What tells an offline site from a degraded one: the map draws them red and amber.
    let site_status = &row["currentMonitorStatus"];
    assert_eq!(
        (
            &site_status["isOperationalState"],
            &site_status["isOfflineState"]
        ),
        (&json!(false), &json!(true))
    );
    fx.assert_refused_where_the_link_does_not_let_in(&map, "network-site")
        .await
}

#[tokio::test]
async fn host_list_lists_its_hosts_and_follows_a_host_variable() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    let host = |project: Uuid, name: &str, os: &str, extra: Vec<(&'static str, Value)>| {
        let mut values = vec![
            ("projectId", id(project)),
            ("name", json!(name)),
            ("osType", json!(os)),
            ("isArchived", json!(false)),
        ];
        for (column, value) in extra {
            values.retain(|(c, _)| *c != column);
            values.push((column, value));
        }
        values
    };
    let web = fx
        .insert(
            "Host",
            &host(
                fx.project,
                "web-1",
                "linux",
                vec![("otelCollectorStatus", json!("connected"))],
            ),
        )
        .await?;
    let db = fx
        .insert("Host", &host(fx.project, "db-1", "linux", vec![]))
        .await?;
    let _windows = fx
        .insert("Host", &host(fx.project, "win-1", "windows", vec![]))
        .await?;
    let _archived = fx
        .insert(
            "Host",
            &host(
                fx.project,
                "old-1",
                "linux",
                vec![("isArchived", json!(true))],
            ),
        )
        .await?;
    let _foreign = fx
        .insert("Host", &host(fx.other_project, "web-1", "linux", vec![]))
        .await?;
    let list = widget("HostList", json!({ "osTypeFilter": "linux" }));
    let dashboard = fx
        .insert(
            "Dashboard",
            &[
                ("projectId", id(fx.project)),
                ("name", json!("Hosts")),
                (
                    "dashboardViewConfig",
                    json!({ "components": [list.clone()], "variables": [
                        { "id": "host", "name": "host", "type": "Telemetry Attribute", "attributeKey": "host.name" },
                    ] }),
                ),
                ("isPublicDashboard", json!(true)),
            ],
        )
        .await?;
    let (status, body) = fx
        .list(
            dashboard,
            "host",
            json!({ "componentId": list["componentId"] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), vec![db.to_string(), web.to_string()]);
    assert_eq!(
        keys(&rows(&body)[0]),
        key_set(&[
            "_id",
            "name",
            "otelCollectorStatus",
            "osType",
            "osVersion",
            "cpuCores",
            "totalMemoryBytes",
            "lastSeenAt"
        ])
    );
    let (_, picked) = fx
        .list(dashboard, "host", json!({ "componentId": list["componentId"], "variables": [{ "id": "host", "selectedValue": "web-1" }] }))
        .await?;
    assert_eq!(ids(&picked), vec![web.to_string()]);
    fx.assert_refused_where_the_link_does_not_let_in(&list, "host")
        .await
}

#[tokio::test]
async fn kubernetes_lists_read_only_their_kind_and_clusters() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    let cluster = fx
        .insert(
            "KubernetesCluster",
            &[("projectId", id(fx.project)), ("name", json!("prod"))],
        )
        .await?;
    let staging = fx
        .insert(
            "KubernetesCluster",
            &[("projectId", id(fx.project)), ("name", json!("staging"))],
        )
        .await?;
    let foreign_cluster = fx
        .insert(
            "KubernetesCluster",
            &[("projectId", id(fx.other_project)), ("name", json!("prod"))],
        )
        .await?;
    let resource = |project: Uuid,
                    cluster: Uuid,
                    kind: &str,
                    name: &str,
                    extra: Vec<(&'static str, Value)>| {
        let mut values = vec![
            ("projectId", id(project)),
            ("kubernetesClusterId", id(cluster)),
            ("kind", json!(kind)),
            ("name", json!(name)),
            ("namespaceKey", json!("default")),
        ];
        values.extend(extra);
        values
    };
    let failed = fx
        .insert(
            "KubernetesResource",
            &resource(
                fx.project,
                cluster,
                "Pod",
                "api-1",
                vec![("phase", json!("Failed"))],
            ),
        )
        .await?;
    let running = fx
        .insert(
            "KubernetesResource",
            &resource(
                fx.project,
                cluster,
                "Pod",
                "api-2",
                vec![("phase", json!("Running"))],
            ),
        )
        .await?;
    let pending = fx
        .insert(
            "KubernetesResource",
            &resource(
                fx.project,
                cluster,
                "Pod",
                "api-3",
                vec![("phase", json!("Pending"))],
            ),
        )
        .await?;
    let no_phase = fx
        .insert(
            "KubernetesResource",
            &resource(fx.project, cluster, "Pod", "api-4", vec![]),
        )
        .await?;
    let _other_cluster_pod = fx
        .insert(
            "KubernetesResource",
            &resource(
                fx.project,
                staging,
                "Pod",
                "api-9",
                vec![("phase", json!("Failed"))],
            ),
        )
        .await?;
    let _other_namespace_pod = fx
        .insert(
            "KubernetesResource",
            &resource(
                fx.project,
                cluster,
                "Pod",
                "sys-1",
                vec![("namespaceKey", json!("kube-system"))],
            ),
        )
        .await?;
    let node = fx
        .insert(
            "KubernetesResource",
            &resource(
                fx.project,
                cluster,
                "Node",
                "node-1",
                vec![("isReady", json!(false))],
            ),
        )
        .await?;
    let _foreign_pod = fx
        .insert(
            "KubernetesResource",
            &resource(
                fx.other_project,
                foreign_cluster,
                "Pod",
                "api-1",
                vec![("phase", json!("Failed"))],
            ),
        )
        .await?;

    let pods = widget(
        "KubernetesPodList",
        json!({ "kubernetesClusterIds": [cluster.to_string()], "namespaces": " default , " }),
    );
    let nodes = widget(
        "KubernetesNodeList",
        json!({ "readinessFilter": "not-ready" }),
    );
    let dashboard = fx.public_dashboard(&[pods.clone(), nodes.clone()]).await?;

    let (status, body) = fx
        .list(
            dashboard,
            "kubernetes-resource",
            json!({ "componentId": pods["componentId"] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    // Namespace, then name: the order the list always had.
    assert_eq!(
        ids(&body),
        vec![
            failed.to_string(),
            running.to_string(),
            pending.to_string(),
            no_phase.to_string()
        ]
    );
    assert_eq!(
        keys(&rows(&body)[0]),
        key_set(&[
            "_id",
            "name",
            "namespaceKey",
            "phase",
            "kubernetesClusterId",
            "kubernetesCluster"
        ])
    );
    assert_eq!(rows(&body)[0]["kubernetesCluster"]["name"], "prod");
    // By phase, worst first, read rank by rank; a pod with no phase last.
    let (_, by_phase) = fx
        .list(
            dashboard,
            "kubernetes-resource",
            json!({ "componentId": pods["componentId"], "widgetSort": "phase:desc" }),
        )
        .await?;
    assert_eq!(
        ids(&by_phase),
        vec![
            failed.to_string(),
            pending.to_string(),
            running.to_string(),
            no_phase.to_string()
        ]
    );
    let (_, node_body) = fx
        .list(
            dashboard,
            "kubernetes-resource",
            json!({ "componentId": nodes["componentId"] }),
        )
        .await?;
    assert_eq!(ids(&node_body), vec![node.to_string()]);
    fx.assert_refused_where_the_link_does_not_let_in(&pods, "kubernetes-resource")
        .await
}

#[tokio::test]
async fn docker_and_podman_hosts_list_their_live_hosts() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    for (table, resource_type, component_type) in [
        ("DockerHost", "docker-host", "DockerHostList"),
        ("PodmanHost", "podman-host", "PodmanHostList"),
    ] {
        let host = |project: Uuid, name: &str, status: &str, archived: bool| {
            vec![
                ("projectId", id(project)),
                ("name", json!(name)),
                ("otelCollectorStatus", json!(status)),
                ("isArchived", json!(archived)),
            ]
        };
        let connected = fx
            .insert(table, &host(fx.project, "box-1", "connected", false))
            .await?;
        let _disconnected = fx
            .insert(table, &host(fx.project, "box-2", "disconnected", false))
            .await?;
        let _archived = fx
            .insert(table, &host(fx.project, "box-3", "connected", true))
            .await?;
        let _foreign = fx
            .insert(table, &host(fx.other_project, "box-1", "connected", false))
            .await?;
        let list = widget(component_type, json!({ "statusFilter": "connected" }));
        let dashboard = fx.public_dashboard(std::slice::from_ref(&list)).await?;
        let (status, body) = fx
            .list(
                dashboard,
                resource_type,
                json!({ "componentId": list["componentId"] }),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(ids(&body), vec![connected.to_string()], "{resource_type}");
        assert_eq!(
            keys(&rows(&body)[0]),
            key_set(&[
                "_id",
                "name",
                "otelCollectorStatus",
                "containersRunning",
                "containersStopped",
                "containersPaused",
                "osType",
                "osVersion"
            ])
        );
        fx.assert_refused_where_the_link_does_not_let_in(&list, resource_type)
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn container_resources_list_only_their_kind_and_hosts() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    for (host_table, table, host_key, ids_key, prefix) in [
        (
            "DockerHost",
            "DockerResource",
            "dockerHostId",
            "dockerHostIds",
            "docker",
        ),
        (
            "PodmanHost",
            "PodmanResource",
            "podmanHostId",
            "podmanHostIds",
            "podman",
        ),
    ] {
        let host = fx
            .insert(
                host_table,
                &[("projectId", id(fx.project)), ("name", json!("box-1"))],
            )
            .await?;
        let other_host = fx
            .insert(
                host_table,
                &[("projectId", id(fx.project)), ("name", json!("box-2"))],
            )
            .await?;
        let foreign_host = fx
            .insert(
                host_table,
                &[
                    ("projectId", id(fx.other_project)),
                    ("name", json!("box-1")),
                ],
            )
            .await?;
        let resource = |project: Uuid, host: Uuid, kind: &str, name: &str, image: &str| {
            vec![
                ("projectId", id(project)),
                (host_key, id(host)),
                ("kind", json!(kind)),
                ("name", json!(name)),
                ("imageName", json!(image)),
                ("state", json!("running")),
            ]
        };
        let web = fx
            .insert(
                table,
                &resource(fx.project, host, "Container", "web", "nginx:1.27"),
            )
            .await?;
        let _redis = fx
            .insert(
                table,
                &resource(fx.project, host, "Container", "cache", "redis:7"),
            )
            .await?;
        let _elsewhere = fx
            .insert(
                table,
                &resource(fx.project, other_host, "Container", "web-2", "nginx:1.27"),
            )
            .await?;
        let _foreign = fx
            .insert(
                table,
                &resource(
                    fx.other_project,
                    foreign_host,
                    "Container",
                    "web",
                    "nginx:1.27",
                ),
            )
            .await?;
        let image = fx
            .insert(table, &resource(fx.project, host, "Image", "nginx", ""))
            .await?;
        let network = fx
            .insert(table, &resource(fx.project, host, "Network", "bridge", ""))
            .await?;
        let volume = fx
            .insert(table, &resource(fx.project, host, "Volume", "data", ""))
            .await?;

        let containers = widget(
            &format!("{}ContainerList", capitalized(prefix)),
            json!({ ids_key: [host.to_string()], "imageName": " nginx " }),
        );
        let images = widget(
            &format!("{}ImageList", capitalized(prefix)),
            json!({ "nameSearch": "ngi" }),
        );
        let networks = widget(&format!("{}NetworkList", capitalized(prefix)), json!({}));
        let volumes = widget(
            &format!("{}VolumeList", capitalized(prefix)),
            json!({ ids_key: [host.to_string()] }),
        );
        let dashboard = fx
            .public_dashboard(&[
                containers.clone(),
                images.clone(),
                networks.clone(),
                volumes.clone(),
            ])
            .await?;
        for (list, resource_type, expected, expected_keys) in [
            (
                &containers,
                format!("{prefix}-container"),
                web,
                vec![
                    "_id",
                    "name",
                    "imageName",
                    "state",
                    "latestCpuPercent",
                    "latestMemoryBytes",
                    host_key,
                    &format!("{prefix}Host"),
                ],
            ),
            (
                &images,
                format!("{prefix}-image"),
                image,
                vec!["_id", "name", "containerId", &format!("{prefix}Host")],
            ),
            (
                &networks,
                format!("{prefix}-network"),
                network,
                vec!["_id", "name", "state", &format!("{prefix}Host")],
            ),
            (
                &volumes,
                format!("{prefix}-volume"),
                volume,
                vec!["_id", "name", "state", &format!("{prefix}Host")],
            ),
        ] {
            let (status, body) = fx
                .list(
                    dashboard,
                    &resource_type,
                    json!({ "componentId": list["componentId"] }),
                )
                .await?;
            assert_eq!(status, StatusCode::OK, "{resource_type}: {body}");
            assert_eq!(ids(&body), vec![expected.to_string()], "{resource_type}");
            assert_eq!(
                keys(&rows(&body)[0]),
                key_set(&expected_keys),
                "{resource_type}"
            );
            assert_eq!(rows(&body)[0][format!("{prefix}Host")]["name"], "box-1");
            // The widget of one kind is no widget of another resource type.
            let other = if resource_type.ends_with("image") {
                format!("{prefix}-container")
            } else {
                format!("{prefix}-image")
            };
            let (refused, _) = fx
                .list(
                    dashboard,
                    &other,
                    json!({ "componentId": list["componentId"] }),
                )
                .await?;
            assert_eq!(
                refused,
                StatusCode::BAD_REQUEST,
                "{resource_type} as {other}"
            );
            fx.assert_refused_where_the_link_does_not_let_in(list, &resource_type)
                .await?;
        }
    }
    Ok(())
}

fn capitalized(prefix: &str) -> String {
    let mut chars = prefix.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
        .unwrap_or_default()
}

/// One inventory widget of a provider: its records of the widget's kind and parent come back
/// with the fields it draws, and the rest of the project's - another kind, another parent,
/// another status - and another project's do not.
struct InventoryCase {
    parent_table: &'static str,
    parent_key: &'static str,
    parent_ids_key: &'static str,
    table: &'static str,
    resource_type: &'static str,
    component_type: &'static str,
    arguments: Value,
    named: Vec<(&'static str, Value)>,
    unnamed: Vec<Vec<(&'static str, Value)>>,
    keys: Vec<&'static str>,
}

async fn assert_inventory_case(fx: &Fixture, case: InventoryCase) -> TestResult {
    // A project names each of its clusters, pools and arrays once.
    let suffix = Uuid::new_v4().simple().to_string();
    let parent = fx
        .insert(
            case.parent_table,
            &[
                ("projectId", id(fx.project)),
                ("name", json!(format!("main-{suffix}"))),
            ],
        )
        .await?;
    let other_parent = fx
        .insert(
            case.parent_table,
            &[
                ("projectId", id(fx.project)),
                ("name", json!(format!("spare-{suffix}"))),
            ],
        )
        .await?;
    let foreign_parent = fx
        .insert(
            case.parent_table,
            &[
                ("projectId", id(fx.other_project)),
                ("name", json!(format!("main-{suffix}"))),
            ],
        )
        .await?;
    let with_parent = |project: Uuid, parent: Uuid, values: &[(&'static str, Value)]| {
        let mut row = vec![
            ("projectId", id(project)),
            (case.parent_key, id(parent)),
            ("name", json!("a-named")),
        ];
        for (column, value) in values {
            row.retain(|(c, _)| c != column);
            row.push((column, value.clone()));
        }
        row
    };
    let named = fx
        .insert(case.table, &with_parent(fx.project, parent, &case.named))
        .await?;
    for unnamed in &case.unnamed {
        fx.insert(case.table, &with_parent(fx.project, parent, unnamed))
            .await?;
    }
    let _other_parent = fx
        .insert(
            case.table,
            &with_parent(fx.project, other_parent, &case.named),
        )
        .await?;
    let _foreign = fx
        .insert(
            case.table,
            &with_parent(fx.other_project, foreign_parent, &case.named),
        )
        .await?;
    let mut arguments = case.arguments.as_object().cloned().unwrap_or_default();
    arguments.insert(case.parent_ids_key.to_string(), json!([parent.to_string()]));
    let list = widget(case.component_type, Value::Object(arguments));
    let dashboard = fx.public_dashboard(std::slice::from_ref(&list)).await?;
    let (status, body) = fx
        .list(
            dashboard,
            case.resource_type,
            json!({ "componentId": list["componentId"] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{}: {body}", case.component_type);
    assert_eq!(
        ids(&body),
        vec![named.to_string()],
        "{}",
        case.component_type
    );
    assert_eq!(
        keys(&rows(&body)[0]),
        key_set(&case.keys),
        "{}",
        case.component_type
    );
    fx.assert_refused_where_the_link_does_not_let_in(&list, case.resource_type)
        .await
}

#[tokio::test]
async fn proxmox_lists_read_their_kind_cluster_and_status() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    let common_keys = [
        "_id",
        "name",
        "externalId",
        "isUp",
        "proxmoxClusterId",
        "proxmoxCluster",
    ];
    assert_inventory_case(
        &fx,
        InventoryCase {
            parent_table: "ProxmoxCluster",
            parent_key: "proxmoxClusterId",
            parent_ids_key: "proxmoxClusterIds",
            table: "ProxmoxResource",
            resource_type: "proxmox-resource",
            component_type: "ProxmoxNodeList",
            arguments: json!({ "statusFilter": "online" }),
            named: vec![("kind", json!("Node")), ("isUp", json!(true))],
            unnamed: vec![
                vec![("kind", json!("Node")), ("isUp", json!(false))],
                vec![("kind", json!("Guest")), ("isUp", json!(true))],
            ],
            keys: [
                common_keys.as_slice(),
                &["latestCpuPercent", "latestMemoryPercent"],
            ]
            .concat(),
        },
    )
    .await?;
    assert_inventory_case(
        &fx,
        InventoryCase {
            parent_table: "ProxmoxCluster",
            parent_key: "proxmoxClusterId",
            parent_ids_key: "proxmoxClusterIds",
            table: "ProxmoxResource",
            resource_type: "proxmox-resource",
            component_type: "ProxmoxGuestList",
            arguments: json!({ "guestTypeFilter": "lxc", "statusFilter": "stopped" }),
            named: vec![
                ("kind", json!("Guest")),
                ("guestType", json!("lxc")),
                ("isUp", json!(false)),
            ],
            unnamed: vec![
                vec![
                    ("kind", json!("Guest")),
                    ("guestType", json!("qemu")),
                    ("isUp", json!(false)),
                ],
                vec![
                    ("kind", json!("Guest")),
                    ("guestType", json!("lxc")),
                    ("isUp", json!(true)),
                ],
                vec![("kind", json!("Node")), ("isUp", json!(false))],
            ],
            keys: [
                common_keys.as_slice(),
                &["vmid", "guestType", "parentNodeName", "haState"],
            ]
            .concat(),
        },
    )
    .await
}

#[tokio::test]
async fn vmware_lists_read_their_kind_vcenter_and_power() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    let common_keys = [
        "_id",
        "name",
        "externalId",
        "kind",
        "datacenterName",
        "clusterName",
        "latestCpuPercent",
        "latestMemoryPercent",
        "metricsUpdatedAt",
        "vmwareVCenterId",
        "vmwareVCenter",
    ];
    assert_inventory_case(
        &fx,
        InventoryCase {
            parent_table: "VMwareVCenter",
            parent_key: "vmwareVCenterId",
            parent_ids_key: "vmwareVCenterIds",
            table: "VMwareResource",
            resource_type: "vmware-resource",
            component_type: "VMwareHostList",
            arguments: json!({}),
            named: vec![("kind", json!("Host"))],
            unnamed: vec![vec![("kind", json!("VirtualMachine"))]],
            keys: [
                common_keys.as_slice(),
                &["cpuCapacityMhz", "maxMemoryBytes"],
            ]
            .concat(),
        },
    )
    .await?;
    assert_inventory_case(
        &fx,
        InventoryCase {
            parent_table: "VMwareVCenter",
            parent_key: "vmwareVCenterId",
            parent_ids_key: "vmwareVCenterIds",
            table: "VMwareResource",
            resource_type: "vmware-resource",
            component_type: "VMwareVirtualMachineList",
            arguments: json!({ "powerStateFilter": "on", "templateFilter": "exclude" }),
            named: vec![
                ("kind", json!("VirtualMachine")),
                ("isPoweredOn", json!(true)),
                ("isTemplate", json!(false)),
            ],
            unnamed: vec![
                vec![
                    ("kind", json!("VirtualMachine")),
                    ("isPoweredOn", json!(false)),
                    ("isTemplate", json!(false)),
                ],
                vec![
                    ("kind", json!("VirtualMachine")),
                    ("isPoweredOn", json!(true)),
                    ("isTemplate", json!(true)),
                ],
                vec![("kind", json!("Host"))],
            ],
            keys: [
                common_keys.as_slice(),
                &[
                    "hostName",
                    "resourcePoolName",
                    "isPoweredOn",
                    "isTemplate",
                    "latestDiskPercent",
                ],
            ]
            .concat(),
        },
    )
    .await
}

#[tokio::test]
async fn xcp_ng_lists_read_their_kind_pool_and_status() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    assert_inventory_case(
        &fx,
        InventoryCase {
            parent_table: "XcpNgPool",
            parent_key: "xcpNgPoolId",
            parent_ids_key: "xcpNgPoolIds",
            table: "XcpNgResource",
            resource_type: "xcp-ng-resource",
            component_type: "XcpNgHostList",
            arguments: json!({ "statusFilter": "disabled" }),
            named: vec![
                ("kind", json!("Host")),
                ("isUp", json!(true)),
                ("isEnabled", json!(false)),
            ],
            unnamed: vec![
                vec![
                    ("kind", json!("Host")),
                    ("isUp", json!(true)),
                    ("isEnabled", json!(true)),
                ],
                vec![("kind", json!("VM")), ("isEnabled", json!(false))],
            ],
            keys: vec![
                "_id",
                "name",
                "externalId",
                "powerState",
                "isUp",
                "isEnabled",
                "latestCpuPercent",
                "latestMemoryPercent",
                "xcpNgPoolId",
                "xcpNgPool",
            ],
        },
    )
    .await?;
    assert_inventory_case(
        &fx,
        InventoryCase {
            parent_table: "XcpNgPool",
            parent_key: "xcpNgPoolId",
            parent_ids_key: "xcpNgPoolIds",
            table: "XcpNgResource",
            resource_type: "xcp-ng-resource",
            component_type: "XcpNgVmList",
            arguments: json!({ "statusFilter": "running" }),
            named: vec![
                ("kind", json!("VM")),
                ("isUp", json!(true)),
                ("isControlDomain", json!(false)),
            ],
            unnamed: vec![
                // Control domains never reach the list.
                vec![
                    ("kind", json!("VM")),
                    ("isUp", json!(true)),
                    ("isControlDomain", json!(true)),
                ],
                vec![
                    ("kind", json!("VM")),
                    ("isUp", json!(false)),
                    ("isControlDomain", json!(false)),
                ],
            ],
            keys: vec![
                "_id",
                "name",
                "externalId",
                "powerState",
                "isUp",
                "parentHostName",
                "latestCpuPercent",
                "latestMemoryPercent",
                "xcpNgPoolId",
                "xcpNgPool",
            ],
        },
    )
    .await
}

#[tokio::test]
async fn ceph_lists_read_their_kind_cluster_and_state() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    assert_inventory_case(
        &fx,
        InventoryCase {
            parent_table: "CephCluster",
            parent_key: "cephClusterId",
            parent_ids_key: "cephClusterIds",
            table: "CephResource",
            resource_type: "ceph-resource",
            component_type: "CephOsdList",
            arguments: json!({ "stateFilter": "out" }),
            named: vec![
                ("kind", json!("Osd")),
                ("isUp", json!(true)),
                ("isIn", json!(false)),
                ("externalId", json!("osd.1")),
            ],
            unnamed: vec![
                vec![
                    ("kind", json!("Osd")),
                    ("isUp", json!(true)),
                    ("isIn", json!(true)),
                    ("externalId", json!("osd.2")),
                ],
                vec![("kind", json!("Pool")), ("isIn", json!(false))],
            ],
            keys: vec![
                "_id",
                "name",
                "externalId",
                "hostname",
                "deviceClass",
                "isUp",
                "isIn",
                "statBytes",
                "statBytesUsed",
                "cephClusterId",
                "cephCluster",
            ],
        },
    )
    .await?;
    assert_inventory_case(
        &fx,
        InventoryCase {
            parent_table: "CephCluster",
            parent_key: "cephClusterId",
            parent_ids_key: "cephClusterIds",
            table: "CephResource",
            resource_type: "ceph-resource",
            component_type: "CephPoolList",
            arguments: json!({}),
            named: vec![("kind", json!("Pool"))],
            unnamed: vec![vec![("kind", json!("Osd"))]],
            keys: vec![
                "_id",
                "name",
                "externalId",
                "storedBytes",
                "maxAvailBytes",
                "objects",
                "cephClusterId",
                "cephCluster",
            ],
        },
    )
    .await
}

#[tokio::test]
async fn storage_array_lists_read_their_kinds_array_and_status() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    assert_inventory_case(
        &fx,
        InventoryCase {
            parent_table: "StorageArray",
            parent_key: "storageArrayId",
            parent_ids_key: "storageArrayIds",
            table: "StorageArrayResource",
            resource_type: "storage-array-resource",
            component_type: "StorageArrayVolumeList",
            arguments: json!({}),
            named: vec![("kind", json!("Volume"))],
            unnamed: vec![vec![("kind", json!("Drive"))]],
            keys: vec![
                "_id",
                "name",
                "externalId",
                "kind",
                "groupName",
                "capacityBytes",
                "usedBytes",
                "readLatencyUsec",
                "writeLatencyUsec",
                "readIops",
                "writeIops",
                "metricsUpdatedAt",
                "storageArrayId",
                "storageArray",
            ],
        },
    )
    .await?;
    assert_inventory_case(
        &fx,
        InventoryCase {
            parent_table: "StorageArray",
            parent_key: "storageArrayId",
            parent_ids_key: "storageArrayIds",
            table: "StorageArrayResource",
            resource_type: "storage-array-resource",
            component_type: "StorageArrayHardwareList",
            arguments: json!({ "statusFilter": "unhealthy" }),
            named: vec![("kind", json!("Drive")), ("status", json!("failed"))],
            unnamed: vec![
                vec![("kind", json!("Drive")), ("status", json!("ok"))],
                // Never a volume, whatever its status.
                vec![("kind", json!("Volume")), ("status", json!("failed"))],
            ],
            keys: vec![
                "_id",
                "name",
                "externalId",
                "kind",
                "status",
                "statusDetail",
                "componentType",
                "model",
                "capacityBytes",
                "temperatureCelsius",
                "storageArrayId",
                "storageArray",
            ],
        },
    )
    .await
}

#[tokio::test]
async fn docker_swarm_lists_read_their_kind_cluster_and_status() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    assert_inventory_case(
        &fx,
        InventoryCase {
            parent_table: "DockerSwarmCluster",
            parent_key: "dockerSwarmClusterId",
            parent_ids_key: "dockerSwarmClusterIds",
            table: "DockerSwarmResource",
            resource_type: "docker-swarm-resource",
            component_type: "DockerSwarmNodeList",
            arguments: json!({ "roleFilter": "manager", "statusFilter": "notready" }),
            named: vec![
                ("kind", json!("Node")),
                ("role", json!("manager")),
                ("isReady", json!(false)),
            ],
            unnamed: vec![
                vec![
                    ("kind", json!("Node")),
                    ("role", json!("worker")),
                    ("isReady", json!(false)),
                ],
                vec![
                    ("kind", json!("Node")),
                    ("role", json!("manager")),
                    ("isReady", json!(true)),
                ],
                vec![("kind", json!("Service")), ("isReady", json!(false))],
            ],
            keys: vec![
                "_id",
                "name",
                "externalId",
                "role",
                "state",
                "isReady",
                "latestCpuPercent",
                "latestMemoryPercent",
                "dockerSwarmClusterId",
                "dockerSwarmCluster",
            ],
        },
    )
    .await?;
    assert_inventory_case(
        &fx,
        InventoryCase {
            parent_table: "DockerSwarmCluster",
            parent_key: "dockerSwarmClusterId",
            parent_ids_key: "dockerSwarmClusterIds",
            table: "DockerSwarmResource",
            resource_type: "docker-swarm-resource",
            component_type: "DockerSwarmServiceList",
            arguments: json!({ "serviceModeFilter": "global", "statusFilter": "converged" }),
            named: vec![
                ("kind", json!("Service")),
                ("serviceMode", json!("global")),
                ("isReady", json!(true)),
            ],
            unnamed: vec![
                vec![
                    ("kind", json!("Service")),
                    ("serviceMode", json!("replicated")),
                    ("isReady", json!(true)),
                ],
                vec![("kind", json!("Node")), ("isReady", json!(true))],
            ],
            keys: vec![
                "_id",
                "name",
                "externalId",
                "serviceMode",
                "desiredReplicas",
                "runningReplicas",
                "image",
                "isReady",
                "dockerSwarmClusterId",
                "dockerSwarmCluster",
            ],
        },
    )
    .await
}

async fn insert_slo(
    fx: &Fixture,
    project: Uuid,
    name: &str,
    extra: &[(&str, Value)],
) -> TestResult<Uuid> {
    let mut values = vec![
        ("projectId", id(project)),
        ("name", json!(name)),
        ("description", json!("Internal definition")),
        ("sliType", json!("Monitor Uptime")),
        ("targetPercentage", json!(99.9)),
        ("sloStatus", json!("Healthy")),
        ("isEnabled", json!(true)),
        ("isArchived", json!(false)),
    ];
    for (column, value) in extra {
        values.retain(|(c, _)| c != column);
        values.push((column, value.clone()));
    }
    fx.insert("ServiceLevelObjective", &values).await
}

#[tokio::test]
async fn slo_widget_shows_its_one_slo() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    let checkout = insert_slo(
        &fx,
        fx.project,
        "Checkout",
        &[("currentSliPercentage", json!(99.95))],
    )
    .await?;
    let _billing = insert_slo(&fx, fx.project, "Billing", &[]).await?;
    let shared_a = insert_slo(&fx, fx.project, "Shared", &[]).await?;
    let shared_b = insert_slo(&fx, fx.project, "Shared", &[]).await?;
    let _archived = insert_slo(&fx, fx.project, "Retired", &[("isArchived", json!(true))]).await?;
    let foreign = insert_slo(&fx, fx.other_project, "Checkout", &[]).await?;
    let pinned = widget(
        "Slo",
        json!({ "serviceLevelObjectiveId": checkout.to_string() }),
    );
    let pinned_foreign = widget(
        "Slo",
        json!({ "serviceLevelObjectiveId": foreign.to_string() }),
    );
    let follows = widget("Slo", json!({ "serviceLevelObjectiveVariableId": "slo" }));
    let dashboard = fx
        .insert(
            "Dashboard",
            &[
                ("projectId", id(fx.project)),
                ("name", json!("SLOs")),
                (
                    "dashboardViewConfig",
                    json!({ "components": [pinned.clone(), pinned_foreign.clone(), follows.clone()], "variables": [
                        { "id": "slo", "name": "slo", "type": "Telemetry Attribute", "attributeKey": "sloName" },
                    ] }),
                ),
                ("isPublicDashboard", json!(true)),
            ],
        )
        .await?;
    let (status, body) = fx
        .list(dashboard, "slo", json!({ "componentId": pinned["componentId"], "query": { "_id": foreign.to_string() } }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), vec![checkout.to_string()]);
    assert_eq!(
        keys(&rows(&body)[0]),
        key_set(&[
            "_id",
            "name",
            "targetPercentage",
            "currentSliPercentage",
            "errorBudgetRemainingPercentage",
            "errorBudgetRemainingSeconds",
            "currentBurnRate",
            "sloStatus",
            "sliType",
            "errorBudgetRemainingEvents",
            "serviceHours",
            "serviceHoursTimezone",
        ])
    );
    assert_eq!(rows(&body)[0]["currentSliPercentage"], 99.95);
    // A widget pinned to another project's SLO lists nothing of it.
    let (_, foreign_body) = fx
        .list(
            dashboard,
            "slo",
            json!({ "componentId": pinned_foreign["componentId"] }),
        )
        .await?;
    assert_eq!(ids(&foreign_body), Vec::<String>::new());
    // Following the toolbar: the active SLO picked by name, and both rows of a shared name.
    let (_, picked) = fx
        .list(dashboard, "slo", json!({ "componentId": follows["componentId"], "variables": [{ "id": "slo", "selectedValue": "Checkout" }] }))
        .await?;
    assert_eq!(ids(&picked), vec![checkout.to_string()]);
    let (_, shared) = fx
        .list(dashboard, "slo", json!({ "componentId": follows["componentId"], "variables": [{ "id": "slo", "selectedValue": "Shared" }] }))
        .await?;
    let listed: BTreeSet<String> = ids(&shared).into_iter().collect();
    assert_eq!(
        listed,
        [shared_a.to_string(), shared_b.to_string()]
            .into_iter()
            .collect()
    );
    let (_, retired) = fx
        .list(dashboard, "slo", json!({ "componentId": follows["componentId"], "variables": [{ "id": "slo", "selectedValue": "Retired" }] }))
        .await?;
    assert_eq!(ids(&retired), Vec::<String>::new());
    fx.assert_refused_where_the_link_does_not_let_in(&pinned, "slo")
        .await
}

#[tokio::test]
async fn slo_list_lists_the_active_slos_its_settings_name() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    let at_risk = insert_slo(
        &fx,
        fx.project,
        "Checkout",
        &[
            ("sloStatus", json!("At Risk")),
            ("errorBudgetRemainingPercentage", json!(10.0)),
        ],
    )
    .await?;
    let exhausted = insert_slo(
        &fx,
        fx.project,
        "Billing",
        &[
            ("sloStatus", json!("Budget Exhausted")),
            ("errorBudgetRemainingPercentage", json!(-5.0)),
        ],
    )
    .await?;
    let healthy = insert_slo(
        &fx,
        fx.project,
        "Search",
        &[
            ("sloStatus", json!("Healthy")),
            ("errorBudgetRemainingPercentage", json!(80.0)),
        ],
    )
    .await?;
    let disabled = insert_slo(
        &fx,
        fx.project,
        "Legacy",
        &[
            ("sloStatus", json!("At Risk")),
            ("isEnabled", json!(false)),
            ("errorBudgetRemainingPercentage", json!(-50.0)),
        ],
    )
    .await?;
    let _archived = insert_slo(&fx, fx.project, "Retired", &[("isArchived", json!(true))]).await?;
    let _foreign = insert_slo(
        &fx,
        fx.other_project,
        "Elsewhere",
        &[("sloStatus", json!("At Risk"))],
    )
    .await?;
    let all = widget("SloList", json!({}));
    let troubled = widget(
        "SloList",
        json!({ "sloStatuses": ["At Risk", "Budget Exhausted"] }),
    );
    let dashboard = fx
        .public_dashboard(&[all.clone(), troubled.clone()])
        .await?;
    let (status, body) = fx
        .list(
            dashboard,
            "slo-list",
            json!({ "componentId": all["componentId"] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    // Least budget first; a disabled SLO after every enabled one, its frozen budget aside.
    assert_eq!(
        ids(&body),
        vec![
            exhausted.to_string(),
            at_risk.to_string(),
            healthy.to_string(),
            disabled.to_string()
        ]
    );
    assert!(keys(&rows(&body)[0]).contains("isEnabled"));
    assert!(!keys(&rows(&body)[0]).contains("description"));
    // A status filter matches enabled SLOs only.
    let (_, troubled_body) = fx
        .list(
            dashboard,
            "slo-list",
            json!({ "componentId": troubled["componentId"] }),
        )
        .await?;
    assert_eq!(
        ids(&troubled_body),
        vec![exhausted.to_string(), at_risk.to_string()]
    );
    fx.assert_refused_where_the_link_does_not_let_in(&all, "slo-list")
        .await
}

#[tokio::test]
async fn a_resource_the_dashboard_does_not_draw_is_refused() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    let hosts = widget("HostList", json!({}));
    let second = widget("HostList", json!({}));
    let dashboard = fx
        .public_dashboard(&[hosts.clone(), second.clone()])
        .await?;
    for (resource_type, body, message) in [
        (
            "monitor",
            json!({}),
            "This resource is not part of this dashboard.",
        ),
        (
            "host",
            json!({}),
            "A componentId is required to read this resource from this dashboard.",
        ),
        (
            "host",
            json!({ "componentId": Uuid::new_v4().to_string() }),
            "This resource is not part of this dashboard.",
        ),
        (
            "monitors",
            json!({}),
            "Unsupported dashboard resource type: monitors",
        ),
    ] {
        let (status, json) = fx.list(dashboard, resource_type, body).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{resource_type}: {json}");
        assert_eq!(json["message"], message);
    }
    Ok(())
}

#[tokio::test]
async fn list_answer_repeats_the_page_it_was_asked_for() -> TestResult {
    let Some(fx) = Fixture::new().await? else {
        return Ok(());
    };
    let hosts = widget("HostList", json!({ "maxRows": 1 }));
    let dashboard = fx.public_dashboard(std::slice::from_ref(&hosts)).await?;
    for name in ["a", "b"] {
        fx.insert(
            "Host",
            &[
                ("projectId", id(fx.project)),
                ("name", json!(name)),
                ("isArchived", json!(false)),
            ],
        )
        .await?;
    }
    let body = json!({ "componentId": hosts["componentId"] });
    let response = send_json(
        &fx.router,
        Method::POST,
        &format!("/api/dashboard/resource-list/{dashboard}/host"),
        &[],
        &body,
    )
    .await?;
    let answer = response.json()?;
    // The widget's own row cap, whatever the page asks for.
    assert_eq!(rows(&answer).len(), 1);
    assert_eq!(answer["skip"], 0);
    assert_eq!(answer["limit"], 10);
    let refused = send_json(
        &fx.router,
        Method::POST,
        &format!("/api/dashboard/resource-list/{dashboard}/host?limit=-1"),
        &[],
        &body,
    )
    .await?;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    Ok(())
}
