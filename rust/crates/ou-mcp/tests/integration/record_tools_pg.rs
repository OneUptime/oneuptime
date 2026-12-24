//! The record tools over `POST /mcp` and the API's routes, on a PostgreSQL database of the tests'
//! own: what an agent reads of a record, what it is told of a call it wrote wrongly, and that
//! what it declares is what a person would have declared.

use crate::pg_stores::{
    call_tool, mcp_server_with, seed_api_key, seed_list_row, seed_project_and_user,
};
use axum::Router;
use ou_db_pg::{PgHookRegistry, PgServiceConfig};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_jobs::PgJobQueue;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

/// A project whose monitor "Checkout" is down, an API key of its owner, and the MCP server.
struct Outage {
    pool: PgPool,
    project: Uuid,
    key: String,
    severity: Uuid,
    monitor: Uuid,
    policy: Uuid,
    app: Router,
}

impl Outage {
    async fn seed(pool: PgPool) -> Result<Self, Box<dyn Error>> {
        let (project, _, _) =
            seed_project_and_user(&pool, "Alpha", "alpha", "alice@alpha.example.com").await?;
        for (name, order, flag) in [
            ("Identified", 1, "isCreatedState"),
            ("Acknowledged", 2, "isAcknowledgedState"),
            ("Resolved", 3, "isResolvedState"),
        ] {
            seed_list_row(&pool, "IncidentState", project, name, order, Some(flag)).await?;
        }
        let severity =
            seed_list_row(&pool, "IncidentSeverity", project, "Critical", 1, None).await?;
        let insert = |sql: &'static str, of: Uuid| {
            let pool = pool.clone();
            async move {
                let id = Uuid::new_v4();
                let row = sqlx::query(sql).bind(id).bind(of);
                row.execute(&pool).await.map(|_| id)
            }
        };
        let down = insert(
            r#"INSERT INTO "MonitorStatus" (_id, version, "projectId", name, slug, color, priority,
                 "isOfflineState")
               VALUES ($1, 1, $2, 'Down', $1::text, '#dc2626', 1, true)"#,
            project,
        )
        .await?;
        let monitor = insert(
            r#"INSERT INTO "Monitor" (_id, version, "projectId", name, slug, "monitorType",
                 "currentMonitorStatusId")
               SELECT $1, 1, "projectId", 'Checkout', $1::text, 'Manual', _id
               FROM "MonitorStatus" WHERE _id = $2"#,
            down,
        )
        .await?;
        let policy = insert(
            r#"INSERT INTO "OnCallDutyPolicy" (_id, version, "projectId", name, slug)
               VALUES ($1, 1, $2, 'Primary', $1::text)"#,
            project,
        )
        .await?;

        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let mut hooks = PgHookRegistry::new();
        let deps = IncidentsHookDeps::default().with_postgres(pool.clone());
        register_model_hooks(&mut hooks, &deps)?;
        let config = PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        };
        Ok(Self {
            key: seed_api_key(&pool, project, &[("ProjectOwner", None, false)]).await?,
            app: mcp_server_with(config, &pool),
            pool,
            project,
            severity,
            monitor,
            policy,
        })
    }

    /// The incident "Checkout is down" on the monitor, as the tool that declares one describes
    /// its fields.
    fn incident(&self) -> Value {
        json!({
            "title": "Checkout is down",
            "incidentSeverityId": self.severity,
            "monitors": [{ "id": self.monitor }],
            "onCallDutyPolicies": [{ "id": self.policy }],
        })
    }

    /// What the owner's key is answered.
    async fn call(&self, tool: &str, arguments: Value) -> Result<Value, Box<dyn Error>> {
        let answer = call_tool(&self.app, &self.key, tool, arguments).await?;
        Ok(answer["structuredContent"].clone())
    }

    /// A record of `sql`, which takes the new ID and `values`.
    async fn insert(&self, sql: &'static str, values: &[Uuid]) -> Result<Uuid, sqlx::Error> {
        let id = Uuid::new_v4();
        let mut row = sqlx::query(sql).bind(id).bind(self.project);
        for value in values {
            row = row.bind(*value);
        }
        row.execute(&self.pool).await?;
        Ok(id)
    }
}

/// "Declare an incident on Checkout and page the Primary policy": an agent sends the lists its
/// tool describes, and the incident is on the monitor and starts the policy. A client that puts
/// its fields in `data`, as the first releases of this server described them, is still served.
#[tokio::test]
async fn pg_an_incident_declared_as_described_is_on_its_monitor_and_pages_its_policy() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let outage = Outage::seed(pool.clone()).await?;
    let asked = outage.incident();
    for arguments in [asked.clone(), json!({ "data": asked })] {
        let answer = outage.call("create_incident", arguments).await?;
        assert_eq!(answer["success"], true, "{answer}");
        let incident = answer["data"]["_id"].as_str().ok_or("no _id")?;
        let incident = Uuid::parse_str(incident)?;
        let on: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "monitorId" FROM "IncidentMonitor" WHERE "incidentId" = $1"#,
        )
        .bind(incident)
        .fetch_all(&pool)
        .await?;
        assert_eq!(on, [outage.monitor], "{answer}");
        let started: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "onCallDutyPolicyId" FROM "OnCallDutyPolicyExecutionLog"
               WHERE "triggeredByIncidentId" = $1"#,
        )
        .bind(incident)
        .fetch_all(&pool)
        .await?;
        assert_eq!(started, [outage.policy], "{answer}");
    }
    let declared: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "Incident""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(declared, 2);
    Ok(())
}

/// "What is broken right now, and since when?": an agent reads what a record's state, severity
/// and status are called, what it is about, when it began and who made it. The few fields larger
/// than all the rest it reads by naming them.
#[tokio::test]
async fn pg_a_record_is_read_with_what_its_state_severity_and_status_are_called() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let outage = Outage::seed(pool.clone()).await?;
    let project = outage.project;
    let declared = outage.call("create_incident", outage.incident()).await?;
    let incident = Uuid::parse_str(declared["data"]["_id"].as_str().ok_or("no _id")?)?;
    let regions = r#"UPDATE "Incident" SET "customFields" = '{"Region": "Europe"}'"#;
    sqlx::query(regions).execute(&pool).await?;
    let new = Some("isCreatedState");
    let state = seed_list_row(&pool, "AlertState", project, "New", 1, new).await?;
    let high = seed_list_row(&pool, "AlertSeverity", project, "High", 1, None).await?;
    let alert = outage
        .insert(
            r#"INSERT INTO "Alert" (_id, version, "projectId", title, "currentAlertStateId",
                 "alertSeverityId", "monitorId")
               VALUES ($1, 1, $2, 'Slow checkout', $3, $4, $5)"#,
            &[state, high, outage.monitor],
        )
        .await?;
    let ongoing = Some("isOngoingState");
    let kind = "ScheduledMaintenanceState";
    let state = seed_list_row(&pool, kind, project, "Ongoing", 1, ongoing).await?;
    let maintenance = outage
        .insert(
            r#"INSERT INTO "ScheduledMaintenance" (_id, version, "projectId", title, slug,
                 "currentScheduledMaintenanceStateId", "startsAt", "endsAt")
               VALUES ($1, 1, $2, 'Upgrade', $1::text, $3, now(), now() + interval '1 hour')"#,
            &[state],
        )
        .await?;

    for (one, many, id, expected) in [
        (
            "get_incident",
            "list_incidents",
            incident,
            json!({
                "currentIncidentState": { "name": "Identified", "isResolvedState": false },
                "incidentSeverity": { "name": "Critical" },
                "monitors": [{ "_id": outage.monitor }],
                "onCallDutyPolicies": [{ "_id": outage.policy }],
                "createdByActorType": "ApiKey",
            }),
        ),
        (
            "get_alert",
            "list_alerts",
            alert,
            json!({
                "currentAlertState": { "name": "New", "isResolvedState": false },
                "alertSeverity": { "name": "High" },
                "monitor": { "_id": outage.monitor },
            }),
        ),
        (
            "get_monitor",
            "list_monitors",
            outage.monitor,
            json!({
                "currentMonitorStatus": {
                    "name": "Down",
                    "isOperationalState": false,
                    "isOfflineState": true
                },
            }),
        ),
        (
            "get_scheduled_maintenance_event",
            "list_scheduled_maintenance_events",
            maintenance,
            json!({
                "currentScheduledMaintenanceState": {
                    "name": "Ongoing",
                    "isOngoingState": true,
                    "isEndedState": false,
                    "isResolvedState": false
                },
            }),
        ),
    ] {
        let read = outage.call(one, json!({ "id": id })).await?;
        let listed = outage.call(many, json!({})).await?;
        assert_eq!(listed["returnedCount"], 1, "{listed}");
        for record in [&read["data"], &listed["data"][0]] {
            assert_eq!(record["_id"], json!(id), "{one} {read}");
            for (field, value) in expected.as_object().ok_or("an object")? {
                let mut told = record[field].clone();
                // The API names a related record by its ID whatever is asked of it.
                if let (Some(told), None) = (told.as_object_mut(), value.get("_id")) {
                    assert!(told.remove("_id").is_some(), "{one} {field}");
                }
                assert_eq!(&told, value, "{one} {field}");
            }
            for time in ["createdAt", "updatedAt"] {
                let at = record[time]
                    .as_str()
                    .ok_or_else(|| format!("{one} {time}"))?;
                chrono::DateTime::parse_from_rfc3339(at)?;
            }
            assert!(record.get("customFields").is_none(), "{one} {record}");
        }
    }

    // The fields a call names, as a list or as an object, and its large ones only so; a state
    // whose ID it names comes with what it is called.
    let identified: Uuid = sqlx::query_scalar(r#"SELECT "currentIncidentStateId" FROM "Incident""#)
        .fetch_one(&pool)
        .await?;
    let state = json!({ "_id": identified, "name": "Identified", "isResolvedState": false });
    for select in [
        json!(["title", "customFields", "currentIncidentStateId"]),
        json!({ "title": true, "customFields": true, "currentIncidentStateId": true }),
    ] {
        let asked = json!({ "id": incident, "select": select });
        let read = outage.call("get_incident", asked).await?;
        let mut record = read["data"].as_object().cloned().ok_or("no record")?;
        assert!(record.remove("currentIncidentStateId").is_some(), "{read}");
        assert_eq!(
            Value::Object(record),
            json!({
                "_id": incident,
                "title": "Checkout is down",
                "customFields": { "Region": "Europe" },
                "currentIncidentState": state,
            })
        );
    }

    // Who may read incidents and no monitors has the incident, and of its monitors their IDs.
    let reads_incidents = [("ReadProjectIncident", None, false)];
    let key = seed_api_key(&pool, project, &reads_incidents).await?;
    let read = call_tool(&outage.app, &key, "get_incident", json!({ "id": incident })).await?;
    let record = &read["structuredContent"]["data"];
    assert_eq!(record["currentIncidentState"], state, "{read}");
    assert_eq!(record["monitors"], json!([{ "_id": outage.monitor }]));
    let refused = call_tool(&outage.app, &key, "list_monitors", json!({})).await?;
    assert_eq!(refused["isError"], true, "{refused}");
    assert!(!refused.to_string().contains("Checkout"), "{refused}");
    Ok(())
}

/// A filter, an order or a page an agent wrote wrongly is refused in words that say what to
/// send, where it was passed over and every record answered as if it matched.
#[tokio::test]
async fn pg_a_list_asked_for_wrongly_is_refused_and_not_answered_with_every_record() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let outage = Outage::seed(pool.clone()).await?;
    outage.call("create_incident", outage.incident()).await?;
    let no_such_select =
        "Invalid select clause. Cannot select on \"nope\". This column does not exist on Incident.";
    for (arguments, status, words) in [
        (
            json!({ "query": "{\"title\":\"Nothing at all\"}" }),
            None,
            r#"query is an object of field names, such as {"title": "Checkout is down"}, not "{\"title\":\"Nothing at all\"}"."#,
        ),
        (
            json!({ "query": { "title": { "$regex": "down" } } }),
            None,
            r#"Not a value or an operator OneUptime reads: title {"$regex":"down"}."#,
        ),
        (
            json!({ "query": { "nope": "x" } }),
            Some(400),
            "Invalid column on Incident - nope. Column does not exist.",
        ),
        (
            json!({ "sort": "createdAt" }),
            Some(400),
            "Incidents have no field \"0\" to sort by.",
        ),
        (
            json!({ "sort": { "nope": "ASC" } }),
            Some(400),
            "Incidents have no field \"nope\" to sort by.",
        ),
        (json!({ "select": ["nope"] }), Some(400), no_such_select),
        (
            json!({ "limit": -1 }),
            Some(400),
            "positiveNumber cannot be less than 0",
        ),
        (
            json!({ "skip": -1 }),
            Some(400),
            "positiveNumber cannot be less than 0",
        ),
    ] {
        let refused = outage.call("list_incidents", arguments.clone()).await?;
        assert_eq!(refused["success"], false, "{arguments} {refused}");
        assert_eq!(refused["statusCode"], json!(status), "{refused}");
        let said = refused["error"].as_str().unwrap_or_default();
        let said = match status {
            Some(status) => said.strip_prefix(&format!("API request failed: {status} - ")),
            None => Some(said),
        };
        let is_said = said.is_some_and(|said| said.starts_with(words));
        assert!(is_said, "{arguments} {refused}");
    }

    // A filter written as it is described finds its records and no other.
    for (query, count) in [
        (json!({ "title": "Checkout is down" }), 1),
        (json!({ "title": ["Checkout is down", "Another"] }), 1),
        (json!({ "title": ["Another"] }), 0),
        (
            json!({ "title": { "_type": "Search", "value": "checkout" } }),
            1,
        ),
        (
            json!({ "currentIncidentState": { "isResolvedState": false } }),
            1,
        ),
        (
            json!({ "currentIncidentState": { "isResolvedState": true } }),
            0,
        ),
        (json!({ "title": "Nothing at all" }), 0),
    ] {
        let listed = outage.call("list_incidents", json!({ "query": query }));
        let listed = listed.await?;
        assert_eq!(listed["totalCount"], count, "{query} {listed}");
        let counted = outage.call("count_incidents", json!({ "query": query }));
        assert_eq!(counted.await?["count"], count, "{query}");
    }

    // A record that is not there is its route's 404, whatever was asked of it.
    let gone = Uuid::new_v4();
    for (tool, arguments) in [
        ("get_monitor", json!({ "id": gone })),
        ("update_monitor", json!({ "id": gone, "name": "Checkout" })),
        ("delete_monitor", json!({ "id": gone })),
    ] {
        let refused = outage.call(tool, arguments).await?;
        assert_eq!(refused["statusCode"], 404, "{tool} {refused}");
        assert_eq!(
            refused["error"], "API request failed: 404 - Monitor not found.",
            "{tool}"
        );
    }
    Ok(())
}
