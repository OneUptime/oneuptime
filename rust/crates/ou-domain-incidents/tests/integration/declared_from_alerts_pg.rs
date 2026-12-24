//! An incident declared from alerts of which one cannot be linked, handed over or acknowledged
//! (#17513): it is made without an error, pages at once and has all that a new incident has, the
//! other alerts too.

use crate::alert_incident_rules_pg::refuse_rows;
use crate::grouping_rule_episodes_pg::{create, execute, on_a_deep_stack, seed, service};
use crate::rule_patterns_pg::{a_project, row};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{CreateBy, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// A project with a rule that adds a team to its incidents and one that starts their SLA.
struct World {
    pool: PgPool,
    service: PgService,
    rows: HashMap<&'static str, Uuid>,
    acknowledged: Uuid,
    people: [Uuid; 3],
}

/// What an incident has of its alerts: those linked to it, their owners who own it, and those
/// that are acknowledged.
type OfAlerts = [Vec<String>; 3];

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(ToString::to_string).collect()
}

impl World {
    async fn new(pool: &PgPool) -> TestResult<Self> {
        let service = service(pool, &Default::default(), &Default::default())?;
        let rows = a_project(pool).await?;
        let project = rows.get("Project");
        let acknowledged = json!({ "color": "#ff0000", "order": 2, "isAcknowledgedState": true });
        let acknowledged = row(pool, "AlertState", project, acknowledged).await?;
        let mut people = [Uuid::nil(); 3];
        for (person, name) in people.iter_mut().zip(["Ada", "Ben", "Cleo"]) {
            let user = json!({ "name": name, "email": format!("{name}@from-alerts.example.com") });
            *person = row(pool, "User", None, user).await?;
            let member = json!({ "teamId": rows["Team"], "userId": *person,
                "hasAcceptedInvitation": true });
            row(pool, "TeamMember", project, member).await?;
        }
        let owned = json!({ "projectId": project, "name": "Owned", "isEnabled": true,
            "ownerTeams": [rows["Team"]] });
        create(&service, "IncidentOwnerRule", owned).await?;
        let sla = json!({ "projectId": project, "name": "One hour", "order": 1, "isEnabled": true,
            "responseTimeInMinutes": 10, "resolutionTimeInMinutes": 60 });
        create(&service, "IncidentSlaRule", sla).await?;
        Ok(Self {
            pool: pool.clone(),
            service,
            rows,
            acknowledged,
            people,
        })
    }

    /// Three new alerts, each owned by one person.
    async fn alerts(&self) -> TestResult<[Uuid; 3]> {
        let mut alerts = [Uuid::nil(); 3];
        for (at, title) in ["First", "Second", "Third"].into_iter().enumerate() {
            let alert = json!({ "projectId": self.rows["Project"], "title": title,
                "alertSeverityId": self.rows["AlertSeverity"] });
            alerts[at] = create(&self.service, "Alert", alert).await?.parse()?;
            let owner = json!({ "alertId": alerts[at], "userId": self.people[at] });
            let project = self.rows.get("Project");
            row(&self.pool, "AlertOwnerUser", project, owner).await?;
        }
        Ok(alerts)
    }

    /// Declares an incident from the alerts, asks for them to be acknowledged, and answers what
    /// it has of them once it has all that every new incident has.
    async fn declare_from(&self, alerts: &[Uuid; 3]) -> TestResult<OfAlerts> {
        let project = self.rows["Project"];
        let monitor = json!({ "monitorType": "Manual",
            "currentMonitorStatusId": self.rows["MonitorStatus"] });
        let monitor = row(&self.pool, "Monitor", Some(&project), monitor).await?;
        let incident = json!({ "projectId": project, "title": "Checkout is down",
            "incidentSeverityId": self.rows["IncidentSeverity"], "monitors": [monitor],
            "onCallDutyPolicies": [self.rows["OnCallDutyPolicy"]] });
        let mut declared = CreateBy::new(object(incident), InteractionProps::root());
        declared.misc_data_props =
            object(json!({ "alertIdsToLink": alerts, "acknowledgeAlertsToLink": true }));
        let table = find_table("Incident").ok_or("no table")?;
        let created = self.service.create_with(table, declared).await?.record;
        let incident: Uuid = created["_id"].as_str().ok_or("no id")?.parse()?;

        let has: (i64, i64, i64, bool) = sqlx::query_as(
            r#"SELECT (SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog"
                       WHERE "triggeredByIncidentId" = $1),
                      (SELECT COUNT(*) FROM "IncidentSla" WHERE "incidentId" = $1),
                      (SELECT COUNT(*) FROM "IncidentOwnerTeam" WHERE "incidentId" = $1),
                      "disableActiveMonitoringBecauseOfManualIncident"
               FROM "Monitor" WHERE "_id" = $2"#,
        )
        .bind(incident)
        .bind(monitor)
        .fetch_one(&self.pool)
        .await?;
        assert_eq!(
            has,
            (1, 1, 1, true),
            "a page, an SLA, a team, a paused monitor"
        );

        let linked = sqlx::query_scalar(
            r#"SELECT alert."title" FROM "IncidentAlert" link
               JOIN "Alert" alert ON alert."_id" = link."alertId"
               WHERE link."incidentId" = $1 ORDER BY 1"#,
        );
        let owners = sqlx::query_scalar(
            r#"SELECT person."name" FROM "IncidentOwnerUser" owner
               JOIN "User" person ON person."_id" = owner."userId"
               WHERE owner."incidentId" = $1 ORDER BY 1"#,
        );
        let acknowledged = sqlx::query_scalar(
            r#"SELECT "title" FROM "Alert"
               WHERE "_id" = ANY($1) AND "currentAlertStateId" = $2 ORDER BY 1"#,
        );
        Ok([
            linked.bind(incident).fetch_all(&self.pool).await?,
            owners.bind(incident).fetch_all(&self.pool).await?,
            acknowledged
                .bind(alerts.as_slice())
                .bind(self.acknowledged)
                .fetch_all(&self.pool)
                .await?,
        ])
    }
}

#[test]
fn an_alert_that_fails_keeps_nothing_from_the_incident_declared_from_it_pg() -> TestResult {
    on_a_deep_stack(an_alert_that_fails)
}

async fn an_alert_that_fails() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let world = World::new(&pool).await?;
    let (all, but_the_second) = (
        names(&["First", "Second", "Third"]),
        names(&["First", "Third"]),
    );
    let (everybody, but_ben) = (names(&["Ada", "Ben", "Cleo"]), names(&["Ada", "Cleo"]));

    // Nothing goes wrong.
    let alerts = world.alerts().await?;
    let whole = [all.clone(), everybody.clone(), all.clone()];
    assert_eq!(world.declare_from(&alerts).await?, whole);

    // Somebody deletes the second alert as the incident is saved.
    let alerts = world.alerts().await?;
    let second = alerts[1];
    for sql in [
        format!(
            r#"CREATE FUNCTION delete_second() RETURNS trigger LANGUAGE plpgsql AS
               $$ BEGIN DELETE FROM "Alert" WHERE "_id" = '{second}'; RETURN NULL; END $$"#
        ),
        r#"CREATE TRIGGER delete_second AFTER INSERT ON "Incident"
           FOR EACH ROW EXECUTE FUNCTION delete_second()"#
            .to_string(),
    ] {
        execute(&pool, &sql).await?;
    }
    let without_it = [
        but_the_second.clone(),
        but_ben.clone(),
        but_the_second.clone(),
    ];
    assert_eq!(world.declare_from(&alerts).await?, without_it);
    execute(&pool, r#"DROP TRIGGER delete_second ON "Incident""#).await?;

    // The owner of the second cannot be added.
    let alerts = world.alerts().await?;
    let ben = format!(r#"NEW."userId" = '{}'"#, world.people[1]);
    refuse_rows(&pool, "IncidentOwnerUser", &ben).await?;
    let without_ben = [all.clone(), but_ben, all.clone()];
    assert_eq!(world.declare_from(&alerts).await?, without_ben);
    execute(&pool, r#"DROP TRIGGER is_busy ON "IncidentOwnerUser""#).await?;

    // The second cannot be acknowledged.
    let alerts = world.alerts().await?;
    let of_second = format!(r#"NEW."alertId" = '{}'"#, alerts[1]);
    refuse_rows(&pool, "AlertStateTimeline", &of_second).await?;
    let still_open = [all, everybody, but_the_second];
    assert_eq!(world.declare_from(&alerts).await?, still_open);
    Ok(())
}
