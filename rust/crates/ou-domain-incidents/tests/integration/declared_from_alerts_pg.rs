//! An incident declared from alerts. One of which an alert cannot be linked, handed over or
//! acknowledged is made without an error, pages at once and has all that a new incident has, the
//! other alerts too (#17513). It takes what linking and acknowledging each alert takes (#17697).

use crate::alert_incident_rules_pg::refuse_rows;
use crate::grouping_rule_episodes_pg::{create, execute, on_a_deep_stack, seed, service};
use crate::rule_patterns_pg::{a_project, row};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CreateBy, DbError, InteractionProps, PgService, PlanType, UserPermission,
    UserTenantAccessPermission,
};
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
        Ok([
            linked.bind(incident).fetch_all(&self.pool).await?,
            owners.bind(incident).fetch_all(&self.pool).await?,
            self.acknowledged_of(alerts).await?,
        ])
    }

    /// The titles of those of these alerts that are acknowledged.
    async fn acknowledged_of(&self, alerts: &[Uuid]) -> TestResult<Vec<String>> {
        let titles = sqlx::query_scalar(
            r#"SELECT "title" FROM "Alert"
               WHERE "_id" = ANY($1) AND "currentAlertStateId" = $2 ORDER BY 1"#,
        );
        let titles = titles.bind(alerts).bind(self.acknowledged);
        Ok(titles.fetch_all(&self.pool).await?)
    }

    /// A private alert of this team's.
    async fn private_alert_of(&self, team: Uuid) -> TestResult<Uuid> {
        let alert = json!({ "projectId": self.rows["Project"], "title": "Private",
            "alertSeverityId": self.rows["AlertSeverity"], "isPrivate": true });
        let alert = create(&self.service, "Alert", alert).await?.parse()?;
        let owner = json!({ "alertId": alert, "teamId": team });
        let project = self.rows.get("Project");
        row(&self.pool, "AlertOwnerTeam", project, owner).await?;
        Ok(alert)
    }

    /// Ada, with these permissions, each through one of her teams.
    fn ada(&self, grants: Vec<UserPermission>) -> InteractionProps {
        let project = self.rows["Project"].to_string();
        let mut ada = InteractionProps::for_user(self.people[0].to_string(), Some(&project));
        ada.current_plan = Some(PlanType::Enterprise);
        let access = UserTenantAccessPermission {
            permissions: grants,
            is_sso_sign_in_awaited: false,
        };
        ada.user_tenant_access_permission.insert(project, access);
        ada
    }

    async fn declare_as(
        &self,
        who: &InteractionProps,
        alerts: &[Uuid],
        acknowledge: bool,
    ) -> Result<(), DbError> {
        let incident = json!({ "projectId": self.rows["Project"], "title": "Checkout is down",
            "incidentSeverityId": self.rows["IncidentSeverity"] });
        let mut declared = CreateBy::new(object(incident), who.clone());
        declared.misc_data_props =
            object(json!({ "alertIdsToLink": alerts, "acknowledgeAlertsToLink": acknowledge }));
        let table = find_table("Incident").ok_or(DbError::NotFound(String::new()))?;
        self.service.create_with(table, declared).await.map(drop)
    }

    /// How many incidents the project has, and the last number it gave one.
    async fn incidents(&self) -> TestResult<(i64, i64)> {
        let made = sqlx::query_as(
            r#"SELECT (SELECT COUNT(*) FROM "Incident"), COALESCE("incidentCounter", 0)::bigint
               FROM "Project" WHERE "_id" = $1"#,
        );
        Ok(made
            .bind(self.rows["Project"])
            .fetch_one(&self.pool)
            .await?)
    }

    /// That the declaration is refused for this reason, and leaves nothing behind.
    async fn refuses(
        &self,
        who: &InteractionProps,
        (alerts, acknowledge): (&[Uuid], bool),
        why: DbError,
    ) -> TestResult {
        let before = self.incidents().await?;
        let declared = self.declare_as(who, alerts, acknowledge).await;
        assert_eq!(declared, Err(why));
        assert_eq!(self.incidents().await?, before);
        Ok(())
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

#[test]
fn declaring_from_alerts_takes_what_linking_and_acknowledging_each_takes_pg() -> TestResult {
    on_a_deep_stack(who_may_declare_from_alerts)
}

async fn who_may_declare_from_alerts() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let world = World::new(&pool).await?;
    let (team, project) = (world.rows["Team"], world.rows.get("Project"));
    let other_team = row(&pool, "Team", project, json!({ "name": "Backup" })).await?;
    let by = |team: Uuid, permission: &str| {
        UserPermission::allow(permission).with_team(team.to_string(), None::<String>)
    };
    let [first, second, third] = world.alerts().await?;
    let may_link = [by(team, "IncidentMember"), by(team, "AlertViewer")];
    let responder = world.ada(may_link.to_vec());

    // The permission to link alerts to incidents.
    let declares = [by(team, "CreateProjectIncident"), by(team, "AlertViewer")];
    let no_link = "You do not have permission to link alerts to incidents in this project.";
    let refused = DbError::BadData(no_link.to_string());
    let declares = world.ada(declares.to_vec());
    world.refuses(&declares, (&[first], false), refused).await?;
    world.declare_as(&responder, &[first], false).await?;

    // Alerts they can see: one that is not there and one they may not see are told the same.
    let private = world.private_alert_of(other_team).await?;
    for unseen in [private, Uuid::new_v4()] {
        let unseen = [first, unseen];
        let not_there = "One or more of the selected alerts do not exist in this project, or you do not have access to them.";
        let refused = DbError::BadData(not_there.to_string());
        world.refuses(&responder, (&unseen, false), refused).await?;
    }

    // A private alert, with the permission of a team that owns it.
    let private = world.private_alert_of(team).await?;
    let elsewhere = [by(other_team, "IncidentMember"), by(team, "AlertViewer")];
    let not_by_its_team = "Some of the alerts are private, and none of the teams of yours that own them may link them to an incident.";
    let refused = DbError::NotAuthorized(not_by_its_team.to_string());
    let elsewhere = world.ada(elsewhere.to_vec());
    world
        .refuses(&elsewhere, (&[first, private], false), refused)
        .await?;
    world.declare_as(&responder, &[private], false).await?;

    // Each alert that is not acknowledged yet, as on its own page: her permission reaches the
    // alerts with a label, which the second has.
    let label = world.rows["Label"];
    let labelled = format!(
        r#"INSERT INTO "AlertLabel" ("alertId", "labelId") VALUES ('{second}', '{label}')"#
    );
    execute(&pool, &labelled).await?;
    let mut grants = may_link.to_vec();
    grants.push(by(team, "CreateAlertStateTimeline").with_labels([label.to_string()]));
    let on_call = world.ada(grants);
    let no_acknowledging = "You do not have permission to acknowledge one or more of these alerts. Declare the incident without acknowledging them, or ask a Project Admin for permission.";
    let refused = || DbError::BadData(no_acknowledging.to_string());
    let alerts = [first, second, third];
    world
        .refuses(&responder, (&[second], true), refused())
        .await?;
    world
        .refuses(&on_call, (&[second, third], true), refused())
        .await?;
    assert_eq!(world.acknowledged_of(&alerts).await?, names(&[]));
    world.declare_as(&on_call, &[second], true).await?;
    assert_eq!(world.acknowledged_of(&alerts).await?, names(&["Second"]));
    // One that is acknowledged already takes no permission.
    world.declare_as(&responder, &[second], true).await?;

    // Somebody who may do it all, and an API key.
    let member = [by(team, "ProjectMember")];
    let ada = world.ada(member.to_vec());
    world.declare_as(&ada, &[first, second], true).await?;
    let project = world.rows["Project"].to_string();
    let mut key =
        InteractionProps::for_api_key(&project, Uuid::new_v4().to_string(), Some("Deploys"));
    key.current_plan = Some(PlanType::Enterprise);
    key.user_tenant_access_permission = ada.user_tenant_access_permission.clone();
    world.declare_as(&key, &alerts, true).await?;
    let all = names(&["First", "Second", "Third"]);
    assert_eq!(world.acknowledged_of(&alerts).await?, all);
    Ok(())
}
