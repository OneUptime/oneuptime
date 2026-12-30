//! What the SLA of an incident follows of its states (#17445): one that is opened again gets an
//! SLA of its own from then on, and only being acknowledged is a response. And of its edits
//! (#17652): a new severity moves an open SLA, and no edit starts one. And which of a project's
//! rules an incident's SLA is by.

use crate::grouping_rule_episodes_pg::{create, execute, on_a_deep_stack, seed, service};
use crate::rule_patterns_pg::{a_project, row};
use chrono::{Duration, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{DeleteBy, InteractionProps, PgService, UpdateBy};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// An SLA: its status, whether it is resolved, how many minutes ago it started, and how many
/// after that its response and its resolution are due and the response came.
type Sla = (String, bool, i64, i64, i64, Option<i64>);

/// A project whose incidents are to be answered within 15 minutes and resolved within 240.
struct World {
    pool: PgPool,
    service: PgService,
    project: Uuid,
    severity: Uuid,
    states: HashMap<&'static str, Uuid>,
    rule: String,
}

impl World {
    async fn new(pool: &PgPool) -> TestResult<Self> {
        let service = service(pool, &Arc::default(), &Arc::default())?;
        let rows = a_project(pool).await?;
        let project = rows["Project"];
        let mut states = HashMap::from([("Identified", rows["IncidentState"])]);
        for (name, order, flag) in [
            ("In triage", 2, None),
            ("Acknowledged", 3, Some("isAcknowledgedState")),
            ("Investigating", 4, None),
            ("Resolved", 5, Some("isResolvedState")),
            ("Closed", 6, None),
        ] {
            let mut state = json!({ "name": name, "color": "#00ff00", "order": order });
            if let Some(flag) = flag {
                state[flag] = json!(true);
            }
            let state = row(pool, "IncidentState", Some(&project), state).await?;
            states.insert(name, state);
        }
        let rule = json!({ "projectId": project, "name": "All", "order": 1, "isEnabled": true,
            "responseTimeInMinutes": 15, "resolutionTimeInMinutes": 240 });
        let rule = create(&service, "IncidentSlaRule", rule).await?;
        Ok(Self {
            pool: pool.clone(),
            service,
            project,
            severity: rows["IncidentSeverity"],
            states,
            rule,
        })
    }

    /// An incident declared three hours ago.
    async fn incident(&self, more: Value) -> TestResult<String> {
        let mut incident = json!({ "projectId": self.project, "title": "It is down",
            "incidentSeverityId": self.severity,
            "declaredAt": Utc::now() - Duration::minutes(180) });
        for (column, value) in more.as_object().into_iter().flatten() {
            incident[column] = value.clone();
        }
        create(&self.service, "Incident", incident).await
    }

    /// Moves an incident into a state, so many minutes ago; answers the row of its timeline.
    async fn moved(&self, incident: &str, state: &str, minutes: i64) -> TestResult<Uuid> {
        let change = json!({ "projectId": self.project, "incidentId": incident,
            "incidentStateId": self.states[state],
            "startsAt": Utc::now() - Duration::minutes(minutes) });
        let change = create(&self.service, "IncidentStateTimeline", change).await?;
        Ok(Uuid::parse_str(&change)?)
    }

    /// Deletes a row of an incident's timeline, as its page does.
    async fn removed(&self, change: Uuid) -> TestResult {
        let timeline = find_table("IncidentStateTimeline").ok_or("no table")?;
        let delete = DeleteBy::by_id(change, InteractionProps::root());
        self.service.delete_by(timeline, delete).await?;
        Ok(())
    }

    /// Saves something of an incident, as its page does.
    async fn saved(&self, incident: &str, data: Value) -> TestResult {
        let incidents = find_table("Incident").ok_or("no table")?;
        let data = data.as_object().cloned().ok_or("no columns")?;
        let update = UpdateBy::by_id(Uuid::parse_str(incident)?, data, InteractionProps::root());
        assert_eq!(self.service.update_by(incidents, update).await?, 1);
        Ok(())
    }

    /// The names of the rules an incident's SLAs are by.
    async fn rules_of(&self, incident: &str) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT rule."name"
               FROM "IncidentSla" sla JOIN "IncidentSlaRule" rule ON rule."_id" = sla."incidentSlaRuleId"
               WHERE sla."incidentId" = $1::uuid"#,
        )
        .bind(incident)
        .fetch_all(&self.pool)
        .await?)
    }

    /// An incident's SLAs, the oldest first.
    async fn slas(&self, incident: &str) -> TestResult<Vec<Sla>> {
        Ok(sqlx::query_as(
            r#"SELECT "status"::text, "resolvedAt" IS NOT NULL,
                      ROUND(EXTRACT(EPOCH FROM now() - "slaStartedAt") / 60)::int8,
                      ROUND(EXTRACT(EPOCH FROM "responseDeadline" - "slaStartedAt") / 60)::int8,
                      ROUND(EXTRACT(EPOCH FROM "resolutionDeadline" - "slaStartedAt") / 60)::int8,
                      ROUND(EXTRACT(EPOCH FROM "respondedAt" - "slaStartedAt") / 60)::int8
               FROM "IncidentSla" WHERE "incidentId" = $1::uuid ORDER BY "slaStartedAt""#,
        )
        .bind(incident)
        .fetch_all(&self.pool)
        .await?)
    }
}

/// The SLA of an incident resolved ten minutes after it was declared, `responded` minutes after.
fn met(responded: i64) -> Sla {
    ("Met".to_string(), true, 180, 15, 240, Some(responded))
}

/// One that starts now.
fn new(responded: Option<i64>) -> Sla {
    ("On Track".to_string(), false, 0, 15, 240, responded)
}

/// The SLA of an incident that is open since it was declared, to be answered and resolved within
/// so many minutes.
fn open(response: i64, resolution: i64) -> Sla {
    let status = "On Track".to_string();
    (status, false, 180, response, resolution, None)
}

#[test]
fn an_incident_that_is_opened_again_has_a_new_sla_pg() -> TestResult {
    on_a_deep_stack(an_incident_that_is_opened_again)
}

async fn an_incident_that_is_opened_again() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let world = World::new(&pool).await?;
    // No move goes back up the list of states: an incident is opened again by deleting the row
    // that resolved it. Here it is then in the first state, in the acknowledged one, and in one
    // of the project's own.
    for (state, answered, responded) in [
        ("Identified", None, 10),
        ("Acknowledged", Some(0), 5),
        ("Investigating", Some(0), 5),
    ] {
        let incident = world.incident(json!({})).await?;
        if state != "Identified" {
            world.moved(&incident, state, 175).await?;
        }
        let resolved = world.moved(&incident, "Resolved", 170).await?;
        assert_eq!(world.slas(&incident).await?, [met(responded)], "{state}");
        // Moving on from one resolved state to another is no reopening, nor is going back to it.
        let closed = world.moved(&incident, "Closed", 60).await?;
        world.removed(closed).await?;
        assert_eq!(world.slas(&incident).await?, [met(responded)], "{state}");
        world.removed(resolved).await?;
        let both = [met(responded), new(answered)];
        assert_eq!(world.slas(&incident).await?, both, "{state}");
    }
    Ok(())
}

#[test]
fn only_an_incident_that_is_acknowledged_is_responded_to_pg() -> TestResult {
    on_a_deep_stack(only_an_incident_that_is_acknowledged)
}

async fn only_an_incident_that_is_acknowledged() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let world = World::new(&pool).await?;
    let responded = |slas: Vec<Sla>| slas.into_iter().map(|sla| sla.5).collect::<Vec<_>>();
    for (state, is_a_response, is_open) in [
        ("In triage", false, true),
        ("Acknowledged", true, true),
        ("Investigating", true, true),
        ("Resolved", true, false),
        ("Closed", true, false),
    ] {
        // Moved there ten minutes after it was declared.
        let moved = world.incident(json!({})).await?;
        world.moved(&moved, state, 170).await?;
        let at = is_a_response.then_some(10);
        assert_eq!(responded(world.slas(&moved).await?), [at], "{state}");

        // An SLA a person adds to it.
        let sla = json!({ "projectId": world.project, "incidentId": moved,
            "incidentSlaRuleId": world.rule });
        create(&world.service, "IncidentSla", sla).await?;
        assert_eq!(responded(world.slas(&moved).await?), [at, at], "{state}");

        // Declared in the state. One declared resolved has no SLA.
        let state_id = world.states[state];
        let declared = json!({ "currentIncidentStateId": state_id });
        let declared = world.incident(declared).await?;
        let at = is_a_response.then_some(0);
        let expected: Vec<Option<i64>> = is_open.then_some(at).into_iter().collect();
        assert_eq!(responded(world.slas(&declared).await?), expected, "{state}");
    }

    // Triage first: the response is the acknowledgement, and stays it.
    let incident = world.incident(json!({})).await?;
    world.moved(&incident, "In triage", 178).await?;
    world.moved(&incident, "Acknowledged", 160).await?;
    world.moved(&incident, "Investigating", 150).await?;
    assert_eq!(responded(world.slas(&incident).await?), [Some(20)]);
    Ok(())
}

#[test]
fn only_a_new_severity_moves_an_open_sla_and_no_edit_starts_one_pg() -> TestResult {
    on_a_deep_stack(only_a_new_severity_moves_an_open_sla_and_no_edit_starts_one)
}

async fn only_a_new_severity_moves_an_open_sla_and_no_edit_starts_one() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let world = World::new(&pool).await?;
    let project = Some(&world.project);
    let minor = json!({ "name": "Minor", "color": "#ffcc00", "order": 2 });
    let minor = row(&pool, "IncidentSeverity", project, minor).await?;
    let label = row(&pool, "Label", project, json!({ "color": "#000000" })).await?;
    let up = json!({ "color": "#00ff00", "priority": 1 });
    let up = row(&pool, "MonitorStatus", project, up).await?;
    let monitor = json!({ "monitorType": "API", "currentMonitorStatusId": up });
    let monitor = row(&pool, "Monitor", project, monitor).await?;

    let incident = world.incident(json!({})).await?;
    execute(&pool, r#"UPDATE "IncidentSlaRule" SET "isEnabled" = FALSE"#).await?;
    let has_none = world.incident(json!({})).await?;
    // Made since, this rule comes first for every incident.
    let rule = json!({ "order": 0, "isEnabled": true, "responseTimeInMinutes": 5,
        "resolutionTimeInMinutes": 60 });
    row(&pool, "IncidentSlaRule", project, rule).await?;

    for save in [
        json!({ "title": "It is slow", "incidentSeverityId": world.severity }),
        json!({ "incidentSeverity": { "_id": world.severity } }),
        json!({ "description": "p99 is up" }),
        json!({ "labels": [{ "_id": label }] }),
        json!({ "monitors": [{ "_id": monitor }] }),
    ] {
        world.saved(&incident, save.clone()).await?;
        assert_eq!(world.slas(&incident).await?, [open(15, 240)], "{save}");
        world.saved(&has_none, save.clone()).await?;
        assert!(world.slas(&has_none).await?.is_empty(), "{save}");
    }

    // Counted from when the SLA started, three hours ago: it has missed both.
    let save = json!({ "incidentSeverityId": minor });
    world.saved(&incident, save.clone()).await?;
    let mut late = open(5, 60);
    late.0 = "Resolution Breached".to_string();
    assert_eq!(world.slas(&incident).await?, [late]);
    world.saved(&has_none, save).await?;
    assert!(world.slas(&has_none).await?.is_empty());
    Ok(())
}

#[test]
fn an_incident_has_the_sla_of_the_first_rule_in_order_that_is_for_it_pg() -> TestResult {
    on_a_deep_stack(an_incident_has_the_sla_of_the_first_rule_in_order_that_is_for_it)
}

async fn an_incident_has_the_sla_of_the_first_rule_in_order_that_is_for_it() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let world = World::new(&pool).await?;
    let project = Some(&world.project);
    let minor = json!({ "name": "Minor", "color": "#ffcc00", "order": 2 });
    let minor = row(&pool, "IncidentSeverity", project, minor).await?;
    let up = json!({ "color": "#00ff00", "priority": 1 });
    let up = row(&pool, "MonitorStatus", project, up).await?;
    let monitor = json!({ "monitorType": "API", "currentMonitorStatusId": up });
    let api = row(&pool, "Monitor", project, monitor.clone()).await?;
    let website = row(&pool, "Monitor", project, monitor).await?;
    let label = json!({ "color": "#000000" });
    let payments = row(&pool, "Label", project, label.clone()).await?;
    let docs = row(&pool, "Label", project, label).await?;

    // "All", which takes every incident, comes last.
    execute(&pool, r#"UPDATE "IncidentSlaRule" SET "order" = 9"#).await?;
    let severities = ("IncidentSlaRuleIncidentSeverity", "incidentSeverityId");
    let monitors = ("IncidentSlaRuleMonitor", "monitorId");
    let labels = ("IncidentSlaRuleIncidentLabel", "labelId");
    for (name, order, is_enabled, asks) in [
        ("Turned off", 0, false, vec![]),
        ("Minor ones", 2, true, vec![(severities, minor)]),
        ("The website's", 2, true, vec![(monitors, website)]),
        ("The docs'", 2, true, vec![(labels, docs)]),
        (
            "The payment API's",
            3,
            true,
            vec![
                (severities, world.severity),
                (monitors, website),
                (monitors, api),
                (labels, payments),
            ],
        ),
        ("Every other one", 3, true, vec![]),
    ] {
        let rule = json!({ "name": name, "order": order, "isEnabled": is_enabled,
            "responseTimeInMinutes": 5 });
        let rule = row(&pool, "IncidentSlaRule", project, rule).await?;
        for ((table, column), asked) in asks {
            let link = format!(
                r#"INSERT INTO "{table}" ("incidentSlaRuleId", "{column}") VALUES ('{rule}', '{asked}')"#
            );
            execute(&pool, &link).await?;
        }
    }

    let of_api = json!({ "monitors": [{ "_id": api }] });
    let mut of_payment_api = of_api.clone();
    of_payment_api["labels"] = json!([{ "_id": payments }]);
    let mut minor_one = of_payment_api.clone();
    minor_one["incidentSeverityId"] = json!(minor);
    for (incident, rule) in [
        // Two are third in order: the older one first.
        (of_payment_api, "The payment API's"),
        (of_api, "Every other one"),
        (
            json!({ "labels": [{ "_id": payments }] }),
            "Every other one",
        ),
        (json!({}), "Every other one"),
        (minor_one, "Minor ones"),
        (json!({ "monitors": [{ "_id": website }] }), "The website's"),
        (
            json!({ "labels": [{ "_id": payments }, { "_id": docs }] }),
            "The docs'",
        ),
    ] {
        let made = world.incident(incident.clone()).await?;
        assert_eq!(world.rules_of(&made).await?, [rule], "{incident}");
    }
    execute(
        &pool,
        r#"UPDATE "IncidentSlaRule" SET "isEnabled" = FALSE WHERE "name" = 'Every other one'"#,
    )
    .await?;
    let made = world.incident(json!({})).await?;
    assert_eq!(world.rules_of(&made).await?, ["All"]);
    Ok(())
}
