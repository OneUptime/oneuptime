//! "When this goes down" of a monitor in a project with a rule of every kind, asked over HTTP on
//! PostgreSQL: every key of the answer, with what the server on Node.js answered about the same
//! project; and whom a monitor that is not saved yet would tell.

use crate::on_call_world::{
    policies_json, Kind, Level, OnCallWorld, Severity, State, TestResult, ADA, BOB, CAT, DAN, FAY,
    PROJECT,
};
use crate::who_is_told_pg::{add_monitor, object_id};
use crate::who_is_told_readers_pg::{opens, Site, PREVIEW, START};
use axum::http::{Method, StatusCode};
use ou_domain_incidents::who_is_told::for_model::describe_for_model;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

const DRAFT: &str = "/who-is-told/draft";

/// The break of alerts that are left to an episode which pages nobody.
const SILENT_EPISODE: [&str; 3] = [
    "EpisodePagesNobody",
    "AlertGroupingRules",
    "Nobody is paged once this monitor's alerts are in an episode: their grouping rule notifies on the episode instead of each alert, and no on-call policy runs for the episode. Add an on-call policy to the grouping rule, or an on-call rule for alert episodes.",
];

/// The project, with the monitor "Shop" and what tells people of its failures.
struct Shop {
    site: Site,
    monitor: Uuid,
    steps: Value,
    /// The label of the monitor and of the incident "Shop is down".
    production: Uuid,
    /// Pages Dan; after ten minutes Operations; after ten more a schedule with nobody in it.
    critical: Uuid,
    /// Pages Bob.
    by_rule: Uuid,
    /// Pages Cat.
    of_episodes: Uuid,
    every_incident: Uuid,
    down_incidents: Uuid,
    owner_of_down: Uuid,
    owner_of_slow: Uuid,
    declares: Uuid,
    groups_incidents: Uuid,
    groups_alerts: Uuid,
}

/// Runs `sql` with `ids`.
async fn run(pool: &PgPool, sql: &'static str, ids: &[Uuid]) -> TestResult {
    let mut query = sqlx::query(sql);
    for id in ids {
        query = query.bind(*id);
    }
    query.execute(pool).await?;
    Ok(())
}

/// Makes a rule of `table` that is on.
async fn add_rule(
    world: &OnCallWorld,
    table: &str,
    name: &str,
    mut asks: Value,
) -> TestResult<Uuid> {
    asks["projectId"] = json!(PROJECT);
    asks["name"] = json!(name);
    asks["isEnabled"] = json!(true);
    world.create_row(table, asks).await
}

/// Names `owners`, each a "User" or a "Team", in the Episode Owners of a grouping rule on `kind`.
async fn name_episode_owners<const N: usize>(
    world: &OnCallWorld,
    kind: Kind,
    rule: Uuid,
    owners: [(&str, Uuid); N],
) -> TestResult {
    let (of, column) = (kind.table(), kind.table().to_lowercase());
    for (owner, id) in owners {
        let owner_column = owner.to_lowercase();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{of}GroupingRuleEpisodeOwner{owner}"
                   ("{column}GroupingRuleId", "{owner_column}Id")
               VALUES ($1, $2)"#
        )))
        .bind(rule)
        .bind(id)
        .execute(&world.pool)
        .await?;
    }
    Ok(())
}

/// A criteria as the Dashboard saves it: the status it sets, and what it opens.
fn criteria(name: &str, status: Uuid, incidents: &[Value], alerts: &[Value]) -> Value {
    json!({
        "_type": "MonitorCriteriaInstance",
        "value": {
            "id": name,
            "name": name,
            "changeMonitorStatus": true,
            "monitorStatusId": object_id(status),
            "createIncidents": !incidents.is_empty(),
            "incidents": incidents,
            "createAlerts": !alerts.is_empty(),
            "alerts": alerts
        }
    })
}

fn steps(criteria: &[Value]) -> Value {
    json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-1",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": { "monitorCriteriaInstanceArray": criteria }
                    }
                }
            }]
        }
    })
}

impl Shop {
    /// `None` when there is no database to test on.
    async fn new() -> TestResult<Option<Self>> {
        let Some(site) = Site::new().await? else {
            return Ok(None);
        };
        let world = &site.world;
        let pool = &world.pool;
        site.set_up_email().await?;
        let owners = world.team("Owners", &[ADA]).await?;
        run(
            pool,
            r#"INSERT INTO "TeamPermission" ("version", "projectId", "teamId", "permission")
               VALUES (1, $1, $2, 'ProjectOwner')"#,
            &[PROJECT, owners],
        )
        .await?;
        let degraded = Uuid::new_v4();
        run(
            pool,
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
               VALUES ($1, 1, $2, 'Degraded', 'degraded', '#f59e0b', 2)"#,
            &[degraded, PROJECT],
        )
        .await?;
        let operations = world.team("Operations", &[CAT]).await?;
        let nobody = world.schedule("Nobody", &[]).await?;
        let critical = world
            .policy_of(
                "Critical",
                &[
                    Level {
                        people: &[DAN],
                        minutes: 10,
                        ..Level::default()
                    },
                    Level {
                        teams: &[operations],
                        minutes: 10,
                        ..Level::default()
                    },
                    Level {
                        schedules: &[nobody],
                        minutes: 10,
                        ..Level::default()
                    },
                ],
            )
            .await?;
        let by_rule = world.policy("By rule", &[(&[BOB], 10)]).await?;
        let of_episodes = world.policy("Episodes", &[(&[CAT], 10)]).await?;
        let production = site.new_label("production").await?;

        let mut down = opens(
            Kind::Incident,
            "shop-down",
            "{{monitorName}} is down",
            &[critical],
        );
        down["ownerUserIds"] = json!([object_id(BOB)]);
        down["ownerTeamIds"] = json!([object_id(operations)]);
        down["labelIds"] = json!([object_id(production)]);
        let mut quiet = opens(Kind::Incident, "quiet", "Quiet one", &[]);
        quiet["incidentSeverityId"] = object_id(Kind::Incident.severity(Severity::Low));
        let slow = opens(
            Kind::Alert,
            "shop-slow",
            "{{monitorName}} is slow",
            &[critical],
        );
        let mut private = opens(Kind::Alert, "private", "Private slow", &[critical]);
        private["isPrivate"] = json!(true);
        let steps = steps(&[
            criteria("down", site.offline, &[down, quiet], &[]),
            criteria("slow", degraded, &[], &[slow, private]),
            criteria("nothing", site.offline, &[], &[]),
        ]);
        let monitor = add_monitor(
            pool,
            (PROJECT, site.offline),
            "Shop",
            "Website",
            false,
            steps.clone(),
        )
        .await?;
        site.put_label(production, monitor).await?;
        // Its creator owned it first.
        run(
            pool,
            r#"INSERT INTO "MonitorOwnerUser" ("version", "projectId", "monitorId", "userId", "createdAt")
               VALUES (1, $1, $2, $3, now() - interval '2 hours'), (1, $1, $2, $4, now() - interval '1 hour')"#,
            &[PROJECT, monitor, ADA, DAN],
        )
        .await?;

        let rule = |table, name, asks| add_rule(world, table, name, asks);
        let pages = policies_json(&[by_rule]);
        let down_incidents = rule(
            "IncidentOnCallRule",
            "Down",
            json!({ "incidentTitlePattern": "down", "onCallDutyPolicies": pages }),
        )
        .await?;
        let every_incident = rule(
            "IncidentOnCallRule",
            "Every incident",
            json!({ "pageAs": "Observers", "onCallDutyPolicies": pages }),
        )
        .await?;
        // Neither matches: the alerts have no label, and none is of the low severity.
        rule(
            "AlertOnCallRule",
            "Labelled",
            json!({ "alertLabels": [{ "_id": production }], "onCallDutyPolicies": pages }),
        )
        .await?;
        let low = Kind::Alert.severity(Severity::Low);
        rule(
            "AlertOnCallRule",
            "Low",
            json!({ "alertSeverities": [{ "_id": low }], "onCallDutyPolicies": pages }),
        )
        .await?;
        let owner_of_down = rule(
            "IncidentOwnerRule",
            "Owner of down",
            json!({ "incidentTitlePattern": "down", "ownerUsers": [{ "_id": CAT }] }),
        )
        .await?;
        let owner_of_slow = rule(
            "AlertOwnerRule",
            "Owner of slow",
            json!({ "alertTitlePattern": "slow", "ownerTeams": [{ "_id": operations }] }),
        )
        .await?;
        let declares = rule(
            "AlertIncidentRule",
            "Declare",
            json!({
                "alertTitlePattern": "is slow",
                "incidentSeverityId": Kind::Incident.severity(Severity::Critical),
                "declareAfterInMinutes": 7,
            }),
        )
        .await?;
        let of_episode = policies_json(&[of_episodes]);
        let groups_incidents = rule(
            "IncidentGroupingRule",
            "Incidents together",
            json!({ "priority": 1, "onCallDutyPolicies": of_episode }),
        )
        .await?;
        let groups_alerts = rule(
            "AlertGroupingRule",
            "Alerts together",
            json!({ "priority": 1, "onCallDutyPolicies": of_episode }),
        )
        .await?;
        Ok(Some(Self {
            site,
            monitor,
            steps,
            production,
            critical,
            by_rule,
            of_episodes,
            every_incident,
            down_incidents,
            owner_of_down,
            owner_of_slow,
            declares,
            groups_incidents,
            groups_alerts,
        }))
    }

    /// The first policy: whom it pages as the record opens and who comes after, how long each
    /// level waits, who brings Cat the page and what reaches nobody.
    fn critical_policy(&self) -> Value {
        let nobody = "Nobody is on call in schedule Nobody now.";
        let mut cat = person(CAT, "Cat Stevens");
        cat["reachedThrough"] = json!("Team Operations");
        cat["reachedThroughCode"] = json!({ "code": "Team", "name": "Operations" });
        json!({
            "id": self.critical,
            "name": "Critical",
            "isHidden": false,
            "isNamedByCriteria": true,
            "ruleIds": [],
            "pagesAtOnce": true,
            "levelCount": 3,
            "people": [person(DAN, "Dan Rather")],
            "notPaged": [],
            "notPagedCodes": [],
            "laterLevels": [
                {
                    "order": 2,
                    "escalateAfterInMinutes": 10,
                    "people": [cat],
                    "notPaged": [],
                    "notPagedCodes": []
                },
                {
                    "order": 3,
                    "escalateAfterInMinutes": 10,
                    "people": [],
                    "notPaged": [nobody],
                    "notPagedCodes": [
                        { "code": "NobodyOnCall", "scheduleName": "Nobody", "message": nobody }
                    ]
                }
            ]
        })
    }

    /// The policy that `rules` name.
    fn policy_of_rules(&self, rules: &[Uuid]) -> Value {
        one_level(self.by_rule, "By rule", rules, person(BOB, "Bob Kahn"))
    }

    /// The episode that the grouping rule `rule` opens, whom it pages, and whom it emails while
    /// it has no owner of its own.
    fn episode(&self, kind: &str, rule: Uuid, name: &str) -> Value {
        json!({
            "id": rule,
            "name": name,
            "kind": kind,
            "episodePolicies": [{ "id": self.of_episodes, "name": "Episodes" }],
            "episode": {
                "rules": [],
                "policies": [one_level(self.of_episodes, "Episodes", &[], person(CAT, "Cat Stevens"))],
                "owners": project_owners(),
                "ownerRules": []
            }
        })
    }

    fn incident_episode(&self) -> Value {
        self.episode("Incident", self.groups_incidents, "Incidents together")
    }

    fn alert_episode(&self) -> Value {
        self.episode("Alert", self.groups_alerts, "Alerts together")
    }

    /// Changes the grouping rule of the alerts.
    async fn change_alert_grouping(&self, data: Value) -> TestResult {
        let world = &self.site.world;
        world
            .change("AlertGroupingRule", self.groups_alerts, data)
            .await
    }

    /// Takes the policy off the grouping rule of the alerts.
    async fn page_no_alert_episode(&self) -> TestResult {
        run(
            &self.site.world.pool,
            r#"DELETE FROM "AlertGroupingRuleOnCallDutyPolicy" WHERE "alertGroupingRuleId" = $1"#,
            &[self.groups_alerts],
        )
        .await
    }

    /// Has the monitor open `incidents` and `alerts`, and nothing else.
    async fn open_only(&self, incidents: &[Value], alerts: &[Value]) -> TestResult {
        let opened = steps(&[criteria("only", self.site.offline, incidents, alerts)]);
        sqlx::query(r#"UPDATE "Monitor" SET "monitorSteps" = $2 WHERE "_id" = $1"#)
            .bind(self.monitor)
            .bind(opened)
            .execute(&self.site.world.pool)
            .await?;
        Ok(())
    }

    /// Adds a status page with the monitor on it, itself or through the monitor group `group`:
    /// whether it shows incidents, and whether it shows episodes, as `shows` says in that order.
    async fn status_page(
        &self,
        name: &str,
        shows: [bool; 2],
        group: Option<Uuid>,
    ) -> TestResult<Uuid> {
        let pool = &self.site.world.pool;
        let page = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug",
                   "showIncidentsOnStatusPage", "showEpisodesOnStatusPage", "onlyShowScopedIncidents")
               VALUES ($1, 1, $2, $3, $3, $4, $5, FALSE)"#,
        )
        .bind(page)
        .bind(PROJECT)
        .bind(name)
        .bind(shows[0])
        .bind(shows[1])
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "StatusPageResource" ("version", "projectId", "statusPageId",
                   "monitorId", "monitorGroupId", "displayName", "order")
               VALUES (1, $1, $2, $3, $4, 'Shop', 1)"#,
        )
        .bind(PROJECT)
        .bind(page)
        .bind(group.is_none().then_some(self.monitor))
        .bind(group)
        .execute(pool)
        .await?;
        Ok(page)
    }

    /// Adds a rule that posts in the Slack channel "ops" what `event_type` names, when it is all
    /// that `filters` ask.
    async fn chat_rule(&self, name: &str, event_type: &str, filters: Value) -> TestResult<Uuid> {
        let id = sqlx::query_scalar(
            r#"INSERT INTO "WorkspaceNotificationRule" ("version", "projectId", "name", "eventType",
                   "workspaceType", "notificationRule")
               VALUES (1, $1, $2, $3, 'Slack', $4)
               RETURNING "_id""#,
        )
        .bind(PROJECT)
        .bind(name)
        .bind(event_type)
        .bind(json!({
            "shouldPostToExistingChannel": true, "existingChannelNames": "ops",
            "filterCondition": "All", "filters": filters,
        }))
        .fetch_one(&self.site.world.pool)
        .await?;
        Ok(id)
    }
}

/// The project's owners, who are emailed of what has no owner.
fn project_owners() -> Value {
    json!({ "source": "ProjectOwners", "userNames": ["Ada Lovelace"], "teamNames": [] })
}

/// Somebody a policy emails as the record opens.
fn person(id: Uuid, name: &str) -> Value {
    json!({
        "userId": id,
        "name": name,
        "channels": ["Email"],
        "channelsAtOnce": ["Email"],
        "isFallback": false,
        "isReachable": true
    })
}

/// A policy of one level that no criteria names.
fn one_level(id: Uuid, name: &str, rules: &[Uuid], pages: Value) -> Value {
    json!({
        "id": id,
        "name": name,
        "isHidden": false,
        "isNamedByCriteria": false,
        "ruleIds": rules,
        "pagesAtOnce": true,
        "levelCount": 1,
        "people": [pages],
        "notPaged": [],
        "notPagedCodes": []
    })
}

/// The card left out how long a level waits, who brings a person the page, which of their
/// channels go out at once and which schedule has nobody in it; it named an owner the policy
/// pages as one the Created email tells, and the owners of the monitor in another order.
#[tokio::test]
async fn the_card_says_whom_each_record_tells_when_and_through_whom() -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    let reader = shop.site.with(ADA, "ProjectOwner")?;
    let card = shop.site.card(&reader, shop.monitor).await?;
    let (incident, alert) = (
        Kind::Incident.severity(Severity::Critical),
        Kind::Alert.severity(Severity::Critical),
    );
    let rule = |id: Uuid, name: &str| json!({ "id": id, "name": name });
    let every_incident = rule(shop.every_incident, "Every incident");
    let of_operations = json!({
        "source": "OwnerRules", "userNames": [], "teamNames": ["Operations"]
    });
    let events = [
        (
            "/criteria/0/events/0",
            json!({
                "kind": "Incident",
                "id": "shop-down",
                "severityId": incident,
                "title": "Shop is down",
                "severityName": "Critical",
                // Bob is paged as it opens, so the email that names its owners leaves him out.
                "owners": {
                    "source": "Named",
                    "userNames": ["Cat Stevens"],
                    "teamNames": ["Operations"],
                    "pagedOwners": [{ "userId": BOB, "name": "Bob Kahn" }]
                },
                "ownerRules": [rule(shop.owner_of_down, "Owner of down")],
                "rules": [every_incident, rule(shop.down_incidents, "Down")],
                "policies": [
                    shop.critical_policy(),
                    shop.policy_of_rules(&[shop.every_incident, shop.down_incidents])
                ],
                "statusPages": [],
                "groupingRule": shop.incident_episode()
            }),
        ),
        (
            "/criteria/0/events/1",
            json!({
                "kind": "Incident",
                "id": "quiet",
                "severityId": Kind::Incident.severity(Severity::Low),
                "title": "Quiet one",
                "severityName": "Low",
                "owners": project_owners(),
                "ownerRules": [],
                "rules": [every_incident],
                "policies": [shop.policy_of_rules(&[shop.every_incident])],
                "statusPages": [],
                "groupingRule": shop.incident_episode()
            }),
        ),
        (
            "/criteria/1/events/0",
            json!({
                "kind": "Alert",
                "id": "shop-slow",
                "severityId": alert,
                "title": "Shop is slow",
                "severityName": "Critical",
                "owners": of_operations,
                "ownerRules": [rule(shop.owner_of_slow, "Owner of slow")],
                "rules": [],
                "policies": [shop.critical_policy()],
                "statusPages": [],
                "groupingRule": shop.alert_episode(),
                "declares": {
                    "rule": rule(shop.declares, "Declare"),
                    "waitInMinutes": 7,
                    "incident": {
                        "kind": "Incident",
                        "id": "",
                        "severityId": incident,
                        "title": "Shop is slow",
                        "severityName": "Critical",
                        "owners": project_owners(),
                        "ownerRules": [],
                        "rules": [every_incident],
                        "policies": [shop.policy_of_rules(&[shop.every_incident])],
                        "statusPages": [],
                        "groupingRule": shop.incident_episode()
                    }
                }
            }),
        ),
        (
            "/criteria/1/events/1",
            json!({
                "kind": "Alert",
                "id": "private",
                "severityId": alert,
                "title": "Private slow",
                "severityName": "Critical",
                "owners": of_operations,
                "ownerRules": [rule(shop.owner_of_slow, "Owner of slow")],
                "rules": [],
                "policies": [shop.critical_policy()],
                "statusPages": [],
                "isPrivate": true,
                "privacyRules": [],
                "groupingRule": shop.alert_episode()
            }),
        ),
    ];
    for (place, expected) in events {
        assert_eq!(card.pointer(place), Some(&expected), "{place}");
    }

    // The newest owner of the monitor first.
    let owners = json!({
        "source": "MonitorOwners", "userNames": ["Dan Rather", "Ada Lovelace"], "teamNames": []
    });
    let criteria = |at: usize| -> Value {
        let mut criteria = card["criteria"][at].clone();
        criteria["events"] = json!(criteria["events"].as_array().map(Vec::len));
        criteria
    };
    for (at, name, status, color, opened) in [
        (0, "down", "Offline", "#dc2626", 2),
        (1, "slow", "Degraded", "#f59e0b", 2),
        (2, "nothing", "Offline", "#dc2626", 0),
    ] {
        assert_eq!(
            criteria(at),
            json!({
                "id": name,
                "name": name,
                "statusName": status,
                "statusColor": color,
                "statusOwners": owners,
                "events": opened
            })
        );
    }
    assert_eq!(
        card["breaks"],
        json!([{
            "kind": "PolicyLaterLevelReachesNobody",
            "fix": "OnCallPolicy",
            "policyId": shop.critical,
            "policyName": "Critical",
            "levelOrder": 3,
            "message": "On-call policy Critical reaches nobody right now in escalation level 3: nobody is on call there. Add people to it, or put someone on its schedule."
        }])
    );
    assert_eq!(card["monitorName"], "Shop");
    assert_eq!(card["channels"]["serverCanSendEmail"], true);
    for nothing in [
        "workflows",
        "dependencies",
        "maintenanceWindows",
        "statusPageIds",
    ] {
        assert_eq!(card[nothing], json!([]), "{nothing}");
    }
    Ok(())
}

/// A drill of the incident that an alert becomes says which rule declares it and after how long;
/// it said that the rule waits for no time at all.
#[tokio::test]
async fn a_drill_says_how_long_an_alert_waits_until_it_is_an_incident() -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    let reader = shop.site.with(ADA, "ProjectOwner")?;
    let (status, preview) = shop
        .site
        .ask(
            &reader,
            Method::POST,
            PREVIEW,
            Some(json!({ "monitorId": shop.monitor })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(
        preview["events"],
        json!([
            {
                "key": "down:Incident:shop-down:0",
                "criteriaName": "down",
                "recordKind": "Incident",
                "severityName": "Critical",
                "title": "Shop is down",
                "policyCount": 3
            },
            {
                "key": "down:Incident:quiet:1",
                "criteriaName": "down",
                "recordKind": "Incident",
                "severityName": "Low",
                "title": "Quiet one",
                "policyCount": 2
            },
            {
                "key": "slow:Alert:shop-slow:0",
                "criteriaName": "slow",
                "recordKind": "Alert",
                "severityName": "Critical",
                "title": "Shop is slow",
                "policyCount": 2
            },
            {
                "key": "slow:Incident:shop-slow:0:declared",
                "criteriaName": "slow",
                "recordKind": "Incident",
                "severityName": "Critical",
                "title": "Shop is slow",
                "policyCount": 2,
                "declaredBy": { "ruleName": "Declare", "waitInMinutes": 7 }
            },
            {
                "key": "slow:Alert:private:1",
                "criteriaName": "slow",
                "recordKind": "Alert",
                "severityName": "Critical",
                "title": "Private slow",
                "policyCount": 2
            }
        ])
    );
    Ok(())
}

/// The policies that a drill's preview or start lists: the id of each, and the page that its test
/// stands in for.
fn tested_policies(list: &Value) -> Value {
    let policies = list.as_array().into_iter().flatten();
    policies
        .map(|policy| json!([policy["policyId"], policy["recordKind"]]))
        .collect()
}

/// A drill of an incident tests the policies that the incident pages, and those of the episode that
/// its grouping rule opens with it, each by the rules that its real page goes by: Cat, whom both
/// page, has none for the pages of episodes.
#[tokio::test]
async fn a_drill_of_an_incident_tests_the_policies_of_the_episode_that_it_opens_too() -> TestResult
{
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    let pool = &shop.site.world.pool;
    run(
        pool,
        r#"DELETE FROM "UserNotificationRule"
           WHERE "userId" = $1 AND "ruleType" = 'When incident episode on-call policy is executed'"#,
        &[CAT],
    )
    .await?;
    let reader = shop.site.with(ADA, "ProjectOwner")?;
    let drill = json!({ "monitorId": shop.monitor, "eventKey": "down:Incident:shop-down:0" });
    let ask = |uri: &'static str| {
        let body = Some(drill.clone());
        shop.site.ask(&reader, Method::POST, uri, body)
    };
    let tested = json!([
        [shop.critical, "Incident"],
        [shop.by_rule, "Incident"],
        [shop.of_episodes, "IncidentEpisode"],
    ]);
    let (status, shown) = ask(PREVIEW).await?;
    assert_eq!(status, StatusCode::OK, "{shown}");
    assert_eq!(tested_policies(&shown["policies"]), tested);
    // The second level of the first policy pages Cat through Operations.
    let of_the_incident = &shown["policies"][0]["preview"]["walkLevels"][0]["people"][0];
    let of_the_episode = &shown["policies"][2]["preview"]["people"][0];
    for (cat, has_no_rule) in [(of_the_incident, false), (of_the_episode, true)] {
        assert_eq!(cat["userId"], json!(CAT), "{shown}");
        assert_eq!(cat["hasNoRule"], has_no_rule, "{shown}");
    }

    let (status, started) = ask(START).await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    assert_eq!(tested_policies(&started["runs"]), tested);
    let kept: Vec<Option<String>> = sqlx::query_scalar(
        r#"SELECT run."testPageRecordKind" FROM "OnCallDutyPolicyExecutionLog" run
           JOIN "OnCallDutyPolicy" policy ON policy."_id" = run."onCallDutyPolicyId"
           ORDER BY policy."name""#,
    )
    .fetch_all(pool)
    .await?;
    let kept: Vec<&str> = kept.iter().flatten().map(String::as_str).collect();
    assert_eq!(kept, ["Incident", "Incident", "IncidentEpisode"]);
    Ok(())
}

/// The breaks of a card that say that nobody is paged for what opens: what each is, where it is
/// put right and what it says.
fn breaks_of_records(card: &Value) -> Vec<[&str; 3]> {
    let breaks = card["breaks"].as_array().into_iter().flatten();
    breaks
        .filter(|brk| brk["policyId"].is_null())
        .map(|brk| ["kind", "fix", "message"].map(|key| brk[key].as_str().unwrap_or_default()))
        .collect()
}

/// An alert that opens an episode which notifies instead of it pages by none of its own
/// policies, emails no owners and is posted in no chat: the card tells whom its episode pages, a
/// drill of it tests the episode's policies, and an episode that pages nobody is a break.
#[tokio::test]
async fn an_alert_left_to_its_episode_is_told_and_drilled_by_whom_the_episode_pages() -> TestResult
{
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    let reader = shop.site.with(ADA, "ProjectOwner")?;
    let opened = json!([{
        "checkOn": "Alert State", "conditionType": "Contains Any",
        "value": [Kind::Alert.state(State::Created)],
    }]);
    shop.chat_rule("Slowness", "Alert", opened).await?;
    let card = || shop.site.card(&reader, shop.monitor);
    let each = card().await?;
    let slow = |card: &Value| card["criteria"][1]["events"][0].clone();
    assert_eq!(slow(&each)["workspaceRules"][0]["name"], "Slowness");

    shop.change_alert_grouping(json!({ "suppressAlertNotifications": true }))
        .await?;
    let instead = card().await?;
    let mut episode = shop.alert_episode();
    episode["notifiesOnEpisodeOnly"] = json!(true);
    assert_eq!(
        slow(&instead),
        json!({
            "kind": "Alert",
            "id": "shop-slow",
            "severityId": Kind::Alert.severity(Severity::Critical),
            "title": "Shop is slow",
            "severityName": "Critical",
            "owners": { "source": "Named", "userNames": [], "teamNames": [] },
            "ownerRules": [],
            "rules": [],
            "policies": [],
            "statusPages": [],
            "groupingRule": episode,
            "declares": slow(&each)["declares"],
        })
    );
    // Incidents are told as they were.
    assert_eq!(instead["criteria"][0], each["criteria"][0]);
    assert_eq!(breaks_of_records(&instead), Vec::<[&str; 3]>::new());

    let key = "slow:Alert:shop-slow:0";
    let drill = json!({ "monitorId": shop.monitor, "eventKey": key });
    let ask = |uri: &'static str| {
        let body = Some(drill.clone());
        shop.site.ask(&reader, Method::POST, uri, body)
    };
    let (status, preview) = ask(PREVIEW).await?;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["eventKey"], key);
    let of_episodes = json!([[shop.of_episodes, "AlertEpisode"]]);
    assert_eq!(tested_policies(&preview["policies"]), of_episodes);
    let (status, started) = ask(START).await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    assert_eq!(tested_policies(&started["runs"]), of_episodes);
    // What was rehearsed is the alert, whoever it is that its episode pages.
    let last = format!("/on-call-test-page/fire-drill/last/{}", shop.monitor);
    let (status, last) = shop.site.ask(&reader, Method::GET, &last, None).await?;
    assert_eq!(status, StatusCode::OK, "{last}");
    assert_eq!(
        last["fireDrill"]["failure"],
        json!({ "criteriaName": "slow", "recordKind": "Alert", "severityName": "Critical" })
    );

    // The episode pages nobody. "Shop is slow" becomes an incident that pages Bob; "Private slow"
    // becomes none, and the policy that its criteria names never runs.
    shop.page_no_alert_episode().await?;
    let silent = card().await?;
    assert_eq!(breaks_of_records(&silent), [SILENT_EPISODE]);
    let (status, preview) = ask(PREVIEW).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{preview}");
    Ok(())
}

/// A rule that waits for three alerts leaves the first two their own policies, owners and chats,
/// and says from when on its episode notifies instead.
#[tokio::test]
async fn alerts_tell_people_themselves_until_the_episode_that_notifies_instead_opens() -> TestResult
{
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    let reader = shop.site.with(ADA, "ProjectOwner")?;
    let before = shop.site.card(&reader, shop.monitor).await?;
    shop.change_alert_grouping(json!({
        "suppressAlertNotifications": true,
        "enableMinimumAlertCount": true,
        "minimumAlertCount": 3,
    }))
    .await?;
    let mut expected = before["criteria"][1].clone();
    for at in 0..2 {
        let grouping = &mut expected["events"][at]["groupingRule"];
        grouping["notifiesOnEpisodeOnly"] = json!(true);
        grouping["episode"]["recordsToOpen"] = json!(3);
    }
    let card = shop.site.card(&reader, shop.monitor).await?;
    assert_eq!(card["criteria"][1], expected);
    assert_eq!(breaks_of_records(&card), Vec::<[&str; 3]>::new());

    // Its own policy pages for an alert, and nobody once three of them are an episode.
    shop.page_no_alert_episode().await?;
    let card = shop.site.card(&reader, shop.monitor).await?;
    assert_eq!(
        card["criteria"][1]["events"][1]["policies"],
        json!([shop.critical_policy()])
    );
    assert_eq!(breaks_of_records(&card), [SILENT_EPISODE]);
    Ok(())
}

/// An episode emails owners of its own: those its grouping rule names, and those that the owner
/// rules for episodes add, which see it before its label rules do. The chat rules for episodes see
/// it after. The card says both, of an episode that pages nobody too, and a rule that its reader
/// may not read keeps its place without its name.
#[tokio::test]
async fn the_card_says_whom_an_episode_emails_and_which_chats_post_it() -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    let world = &shop.site.world;
    let urgent = shop.site.new_label("urgent").await?;
    let support = world.team("Support", &[CAT]).await?;
    let mut episodes = Vec::new();
    for (kind, grouping, event) in [
        (
            Kind::Incident,
            shop.groups_incidents,
            "/criteria/0/events/0",
        ),
        (Kind::Alert, shop.groups_alerts, "/criteria/1/events/0"),
    ] {
        let of = kind.table();
        world
            .change(
                &format!("{of}GroupingRule"),
                grouping,
                json!({ "episodeTitleTemplate": "Trouble with {{monitorName}}" }),
            )
            .await?;
        let owners = [("User", BOB), ("Team", support)];
        name_episode_owners(world, kind, grouping, owners).await?;
        let owner_rules = format!("{of}EpisodeOwnerRule");
        let of_trouble =
            json!({ "episodeTitlePattern": "trouble", "ownerUsers": [{ "_id": DAN }] });
        let of_trouble = add_rule(world, &owner_rules, "Owner of trouble", of_trouble).await?;
        let of_urgent =
            json!({ "episodeLabels": [{ "_id": urgent }], "ownerUsers": [{ "_id": ADA }] });
        add_rule(world, &owner_rules, "Owner of urgent", of_urgent).await?;
        let labels = json!({ "labelsToAdd": [{ "_id": urgent }] });
        add_rule(world, &format!("{of}EpisodeLabelRule"), "Urgent", labels).await?;

        let episode = format!("{of} Episode");
        let asks = |what: &str, condition: &str, value: Value| {
            json!({
                "checkOn": format!("{episode} {what}"), "conditionType": condition, "value": value
            })
        };
        let filters = json!([
            asks("Title", "Starts With", json!("Trouble with Shop")),
            asks("State", "Contains Any", json!([kind.state(State::Created)])),
            asks(
                "Severity",
                "Contains Any",
                json!([kind.severity(Severity::Critical)])
            ),
            asks("Labels", "Contains Any", json!([urgent])),
            asks("Owner", "Contains All", json!([BOB, DAN, support])),
        ]);
        let trouble = shop.chat_rule("Trouble", &episode, filters).await?;
        let of_ada = json!([asks("Owner", "Contains Any", json!([ADA]))]);
        shop.chat_rule("Ada's", &episode, of_ada).await?;
        episodes.push((
            format!("{event}/groupingRule/episode"),
            json!({
                "rules": [],
                "policies": [
                    one_level(shop.of_episodes, "Episodes", &[], person(CAT, "Cat Stevens"))
                ],
                // Its page reaches Cat first, and Support is nobody else.
                "owners": {
                    "source": "Named",
                    "userNames": ["Bob Kahn", "Dan Rather"],
                    "teamNames": [],
                    "pagedOwners": [{ "userId": CAT, "name": "Cat Stevens" }]
                },
                "ownerRules": [{ "id": of_trouble, "name": "Owner of trouble" }],
                "workspaceRules": [{
                    "id": trouble,
                    "name": "Trouble",
                    "workspaceType": "Slack",
                    "channelNames": ["ops"],
                    "createsNewChannel": false,
                    "eventKind": format!("{of}Episode")
                }]
            }),
        ));
    }
    let reader = shop.site.with(ADA, "ProjectOwner")?;
    let card = shop.site.card(&reader, shop.monitor).await?;
    for (place, expected) in &episodes {
        assert_eq!(card.pointer(place), Some(expected), "{place}");
    }

    // Nothing says to who may not read a policy whom it pages.
    let emailed = json!({
        "source": "Named", "userNames": ["Bob Kahn", "Dan Rather"], "teamNames": ["Support"]
    });
    let of_monitors = shop.site.with(BOB, "ReadProjectMonitor")?;
    let card = shop.site.card(&of_monitors, shop.monitor).await?;
    for (place, expected) in &episodes {
        let told = card.pointer(place).ok_or("no episode")?;
        let mut expected = expected.clone();
        expected["ownerRules"][0]["name"] = json!("");
        expected["workspaceRules"][0]["name"] = json!("");
        expected["workspaceRules"][0]["channelNames"] = json!([]);
        assert_eq!(told["owners"], emailed, "{place}");
        for rules in ["ownerRules", "workspaceRules"] {
            assert_eq!(told[rules], expected[rules], "{place} {rules}");
        }
    }

    // An episode of alerts that pages nobody.
    shop.page_no_alert_episode().await?;
    let card = shop.site.card(&reader, shop.monitor).await?;
    let (place, expected) = &mut episodes[1];
    expected["policies"] = json!([]);
    expected["owners"] = emailed;
    assert_eq!(card.pointer(place), Some(&*expected));
    Ok(())
}

/// Each owner of an episode whom no email reaches is named as an incident's or an alert's is: why,
/// and the rule that names them, which is the grouping rule or an owner rule for episodes. A rule
/// that the reader may not read keeps its place without its name. Setup Health and the words for
/// OneUptime AI say the same.
#[tokio::test]
async fn an_episode_s_owners_whom_no_email_reaches_are_named_with_the_rules_that_name_them(
) -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    let world = &shop.site.world;
    let ghosts = world.team("Ghosts", &[]).await?;
    let (elsewhere, theirs) = (Uuid::new_v4(), Uuid::new_v4());
    run(
        &world.pool,
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Elsewhere', 'elsewhere')"#,
        &[elsewhere],
    )
    .await?;
    run(
        &world.pool,
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Theirs', 'theirs')"#,
        &[theirs, elsewhere],
    )
    .await?;
    let ghost = ("Ghosts", "TeamHasNobodyInProject");
    let stranger = ("", "TeamOfAnotherProject");
    let mut episodes = Vec::new();
    for (kind, grouping, grouping_name, event, team, (team_name, why)) in [
        (
            Kind::Incident,
            shop.groups_incidents,
            "Incidents together",
            "/criteria/0/events/0",
            ghosts,
            ghost,
        ),
        (
            Kind::Alert,
            shop.groups_alerts,
            "Alerts together",
            "/criteria/1/events/0",
            theirs,
            stranger,
        ),
    ] {
        name_episode_owners(world, kind, grouping, [("User", FAY), ("Team", team)]).await?;
        let owner_rules = format!("{}EpisodeOwnerRule", kind.table());
        let adds = json!({ "ownerUsers": [{ "_id": FAY }] });
        let adds = add_rule(world, &owner_rules, "Fay's", adds).await?;
        let groups = json!({ "id": grouping, "name": grouping_name });
        episodes.push((
            format!("{event}/groupingRule/episode"),
            json!([
                {
                    "kind": "User", "id": FAY, "name": "", "problem": "NotInProject",
                    "addedBy": "GroupingRule", "rule": groups
                },
                {
                    "kind": "Team", "id": team, "name": team_name, "problem": why,
                    "addedBy": "GroupingRule", "rule": groups
                },
                {
                    "kind": "User", "id": FAY, "name": "", "problem": "NotInProject",
                    "addedBy": "EpisodeOwnerRule", "rule": { "id": adds, "name": "Fay's" }
                }
            ]),
        ));
    }
    world.leave_project(FAY).await?;
    let reader = shop.site.with(ADA, "ProjectOwner")?;
    let card = shop.site.card(&reader, shop.monitor).await?;
    for (place, not_reached) in &episodes {
        let mut owners = project_owners();
        owners["notReached"] = not_reached.clone();
        let told = card.pointer(place).ok_or("no episode")?;
        assert_eq!(told["owners"], owners, "{place}");
        assert_eq!(told["ownerRules"], json!([]), "{place}");
    }
    let words = describe_for_model(&card);
    for told in [
        "    - not emailed, as no Created email can reach them: a person who is not a member of the project (named as an episode owner in grouping rule \"Incidents together\"); team \"Ghosts\", which has nobody in it who is a member of the project (named as an episode owner in grouping rule \"Incidents together\"); a person who is not a member of the project (added by episode owner rule \"Fay's\")",
        "    - not emailed, as no Created email can reach them: a person who is not a member of the project (named as an episode owner in grouping rule \"Alerts together\"); a team of another project (named as an episode owner in grouping rule \"Alerts together\"); a person who is not a member of the project (added by episode owner rule \"Fay's\")",
    ] {
        assert!(words.contains(told), "{words}");
    }

    // A rule that its reader may not read.
    let of_monitors = shop.site.with(BOB, "ReadProjectMonitor")?;
    let card = shop.site.card(&of_monitors, shop.monitor).await?;
    for (place, not_reached) in &episodes {
        let mut unnamed = not_reached.clone();
        for owner in unnamed.as_array_mut().into_iter().flatten() {
            owner["rule"]["name"] = json!("");
        }
        let told = card.pointer(place).ok_or("no episode")?;
        assert_eq!(told["owners"]["notReached"], unnamed, "{place}");
    }

    let reader = shop.site.with(ADA, "ProjectOwner")?;
    let (status, health) = shop
        .site
        .ask(&reader, Method::GET, "/setup-health?refresh=true", None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{health}");
    let findings = health["findings"].as_array().into_iter().flatten();
    let mut said: Vec<[&str; 3]> = findings
        .filter(|finding| finding["check"] == json!("owner_not_emailed"))
        .map(|finding| {
            let words = [
                &finding["record"]["kind"],
                &finding["fix"],
                &finding["sentence"],
            ];
            words.map(|word| word.as_str().unwrap_or_default())
        })
        .collect();
    said.sort_unstable();
    assert_eq!(
        said,
        [
            [
                "AlertEpisodeOwnerRule",
                "AlertEpisodeOwnerRules",
                "Episode owner rule Fay's adds someone who isn't a member of this project as an owner, so they aren't emailed."
            ],
            [
                "AlertGroupingRule",
                "AlertGroupingRules",
                "Grouping rule Alerts together names a team of another project as an episode owner, so nobody is emailed through it."
            ],
            [
                "AlertGroupingRule",
                "AlertGroupingRules",
                "Grouping rule Alerts together names someone who isn't a member of this project as an episode owner, so they aren't emailed."
            ],
            [
                "IncidentEpisodeOwnerRule",
                "IncidentEpisodeOwnerRules",
                "Episode owner rule Fay's adds someone who isn't a member of this project as an owner, so they aren't emailed."
            ],
            [
                "IncidentGroupingRule",
                "IncidentGroupingRules",
                "Grouping rule Incidents together names someone who isn't a member of this project as an episode owner, so they aren't emailed."
            ],
            [
                "Team",
                "TeamMembers",
                "Team Ghosts has nobody in it who is a member of this project, so nobody is emailed through it."
            ],
        ]
    );
    Ok(())
}

/// What Setup Health lists for `reader` of the owners whom no email reaches: where each is put
/// right.
async fn owners_not_emailed(shop: &Shop, reader: &str) -> TestResult<Vec<String>> {
    let uri = "/setup-health?refresh=true";
    let (status, health) = shop.site.ask(reader, Method::GET, uri, None).await?;
    assert_eq!(status, StatusCode::OK, "{health}");
    let findings = health["findings"].as_array().into_iter().flatten();
    let mut fixes: Vec<String> = findings
        .filter(|finding| finding["check"] == json!("owner_not_emailed"))
        .filter_map(|finding| finding["fix"].as_str().map(str::to_string))
        .collect();
    fixes.sort_unstable();
    Ok(fixes)
}

/// An episode that a privacy rule for episodes makes private is told to who could not open it as a
/// private incident or alert is: that it opens, how bad it is and the rule that makes it private.
/// Its owners, the people of a team that owns it and the project's owners are told what they were
/// told of it before the rule. The words for OneUptime AI and Setup Health keep to the same.
#[tokio::test]
async fn a_private_episode_tells_who_could_not_open_it_only_that_it_opens_and_why_it_is_private(
) -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    let (site, world) = (&shop.site, &shop.site.world);
    let support = world.team("Support", &[CAT]).await?;
    let groupings = [
        (Kind::Incident, shop.groups_incidents),
        (Kind::Alert, shop.groups_alerts),
    ];
    for (kind, grouping) in groupings {
        // Fay is in the project no more: no email reaches her.
        let owners = [("User", BOB), ("Team", support), ("User", FAY)];
        name_episode_owners(world, kind, grouping, owners).await?;
    }
    world.leave_project(FAY).await?;
    let its_owners = [
        site.with(ADA, "ProjectOwner")?,
        site.with(BOB, "ProjectMember")?,
        site.with(CAT, "ProjectMember")?,
    ];
    let member = site.with(DAN, "ProjectMember")?;
    let mut before = Vec::new();
    for reader in &its_owners {
        before.push(site.card(reader, shop.monitor).await?);
    }
    let open_to_all = site.card(&member, shop.monitor).await?;
    let fixes = ["AlertGroupingRules", "IncidentGroupingRules"];
    assert_eq!(owners_not_emailed(&shop, &member).await?, fixes);

    let mut rules = Vec::new();
    for (kind, _) in groupings {
        let name = format!("Private {} episodes", kind.table().to_lowercase());
        let table = format!("{}EpisodePrivacyRule", kind.table());
        let rule = add_rule(world, &table, &name, json!({})).await?;
        rules.push(json!({ "id": rule, "name": name }));
    }
    for (reader, before) in its_owners.iter().zip(&before) {
        let card = site.card(reader, shop.monitor).await?;
        for told in ["criteria", "breaks"] {
            assert_eq!(card[told], before[told], "{told}");
        }
    }
    let grouped = [
        ("/0/events/0", &rules[0]),
        ("/0/events/1", &rules[0]),
        ("/1/events/0", &rules[1]),
        ("/1/events/0/declares/incident", &rules[0]),
    ];
    let mut expected = open_to_all["criteria"].clone();
    for (place, rule) in grouped {
        let opened = expected.pointer_mut(place).ok_or("nothing opens there")?;
        let severity = opened["severityName"].clone();
        opened["groupingRule"]["episodePolicies"] = json!([]);
        opened["groupingRule"]["episode"] = json!({
            "severityName": severity,
            "rules": [],
            "policies": [],
            "isPrivate": true,
            "privacyRules": [rule],
            "isHidden": true
        });
    }
    let card = site.card(&member, shop.monitor).await?;
    assert_eq!(card["criteria"], expected);
    let words = describe_for_model(&card);
    for rule in ["Private incident episodes", "Private alert episodes"] {
        let told = format!("- the episode it opens (Critical) is private and not the person's to see, so who it tells is not shown to them; made private by \"{rule}\"");
        assert!(words.contains(&told), "{words}");
    }
    let told = format!("{card}\n{words}");
    let policy = shop.of_episodes.to_string();
    for of_episode in [policy.as_str(), "\"Episodes\"", "Support"] {
        assert!(!told.contains(of_episode), "{of_episode}: {told}");
    }
    assert_eq!(owners_not_emailed(&shop, &its_owners[0]).await?, fixes);
    assert_eq!(
        owners_not_emailed(&shop, &member).await?,
        Vec::<String>::new()
    );

    // A rule that the reader may not read keeps its place without its name.
    let of_monitors = site.with(DAN, "ReadProjectMonitor")?;
    let card = site.card(&of_monitors, shop.monitor).await?;
    for (place, rule) in grouped {
        let episode = format!("/criteria{place}/groupingRule/episode");
        let episode = card.pointer(&episode).ok_or("no episode")?;
        let unnamed = json!([{ "id": rule["id"], "name": "" }]);
        assert_eq!(episode["privacyRules"], unnamed, "{place}");
        assert_eq!(episode["isHidden"], true, "{place}");
    }

    // That it pages nobody is told to who may open it. The alert becomes no incident.
    let member = site.with(DAN, "ProjectMember")?;
    let late = opens(Kind::Alert, "shop-late", "Shop answers late", &[]);
    shop.open_only(&[], &[late]).await?;
    shop.change_alert_grouping(json!({ "suppressAlertNotifications": true }))
        .await?;
    shop.page_no_alert_episode().await?;
    let card = site.card(&its_owners[0], shop.monitor).await?;
    assert_eq!(breaks_of_records(&card), [SILENT_EPISODE]);
    let card = site.card(&member, shop.monitor).await?;
    assert_eq!(breaks_of_records(&card), Vec::<[&str; 3]>::new());
    Ok(())
}

/// The card of a monitor that is being made named the project's owners as those a change of its
/// status tells, though its creator will own it, and knew nothing of its labels: the rules on
/// them were left out. That of a saved monitor went by the name typed into the form.
#[tokio::test]
async fn a_draft_tells_whom_the_monitor_will_tell_once_it_is_saved() -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    let labelled = shop
        .site
        .world
        .create_row(
            "IncidentOnCallRule",
            json!({
                "projectId": PROJECT,
                "name": "Production",
                "isEnabled": true,
                "monitorLabels": [{ "_id": shop.production }],
                "onCallDutyPolicies": policies_json(&[shop.of_episodes]),
            }),
        )
        .await?;
    let drafts = |reader: String, extra: Value| {
        let mut body = json!({
            "monitorType": "Website",
            "name": "Draft",
            "monitorSteps": shop.steps,
        });
        for (key, value) in extra.as_object().into_iter().flatten() {
            body[key] = value.clone();
        }
        let site = &shop.site;
        async move { site.ask(&reader, Method::POST, DRAFT, Some(body)).await }
    };
    let rules_of = |draft: &Value| -> Vec<Value> {
        let rules = draft["criteria"][0]["events"][0]["rules"].as_array();
        let rules = rules.into_iter().flatten();
        rules.map(|rule| rule["id"].clone()).collect()
    };
    let owner = shop.site.with(ADA, "ProjectOwner")?;

    let (status, new) = drafts(owner.clone(), json!({ "labelIds": [shop.production] })).await?;
    assert_eq!(status, StatusCode::OK, "{new}");
    assert_eq!(new["monitorId"], "");
    assert_eq!(new["monitorName"], "Draft");
    assert_eq!(new["criteria"][0]["events"][0]["title"], "Draft is down");
    assert_eq!(
        new["criteria"][0]["statusOwners"],
        json!({ "source": "MonitorOwners", "userNames": ["Ada Lovelace"], "teamNames": [] })
    );
    assert_eq!(
        rules_of(&new),
        [
            json!(labelled),
            json!(shop.every_incident),
            json!(shop.down_incidents)
        ]
    );
    let (_, unlabelled) = drafts(owner.clone(), json!({})).await?;
    assert_eq!(
        rules_of(&unlabelled),
        [json!(shop.every_incident), json!(shop.down_incidents)]
    );

    // Of one that is saved, only its criteria are the form's.
    let edit = json!({ "monitorId": shop.monitor, "name": "Renamed", "labelIds": [] });
    let (status, saved) = drafts(owner, edit).await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["monitorId"], json!(shop.monitor));
    assert_eq!(saved["criteria"][0]["events"][0]["title"], "Shop is down");
    assert_eq!(
        saved["criteria"][0]["statusOwners"]["userNames"],
        json!(["Dan Rather", "Ada Lovelace"])
    );
    assert_eq!(rules_of(&saved), rules_of(&new));

    // Who may not make a monitor is not told whom one would tell.
    let reader = shop.site.with(BOB, "ReadProjectMonitor")?;
    let (status, refused) = drafts(reader, json!({})).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert_eq!(refused.get("criteria"), None);
    Ok(())
}

/// A page that shows only the incidents limited to it was named as one that shows the monitor's:
/// an incident that a monitor opens is limited to no page.
#[tokio::test]
async fn a_page_for_incidents_limited_to_it_is_not_said_to_show_a_monitor_s() -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    let (every, limited) = (Uuid::new_v4(), Uuid::new_v4());
    run(
        &shop.site.world.pool,
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug", "onlyShowScopedIncidents")
           VALUES ($1, 1, $3, 'Every incident', 'every', FALSE), ($2, 1, $3, 'Limited', 'limited', TRUE)"#,
        &[every, limited, PROJECT],
    )
    .await?;
    run(
        &shop.site.world.pool,
        r#"INSERT INTO "StatusPageResource" ("version", "projectId", "statusPageId", "monitorId", "displayName", "order")
           VALUES (1, $3, $1, $4, 'Shop', 1), (1, $3, $2, $4, 'Shop', 1)"#,
        &[every, limited, PROJECT, shop.monitor],
    )
    .await?;
    let reader = shop.site.with(ADA, "ProjectOwner")?;
    let card = shop.site.card(&reader, shop.monitor).await?;
    let events = &card["criteria"][0]["events"];
    let shown = json!([{ "id": every, "name": "Every incident" }]);
    for event in [&events[0], &events[1]] {
        assert_eq!(event["statusPages"], shown, "{}", event["title"]);
    }
    assert_eq!(card["statusPageIds"], json!([every]));
    Ok(())
}

/// An episode of incidents shows on the status pages that show episodes and have the monitor on
/// them, when its grouping rule shows its episodes there: on none while a privacy rule for episodes
/// makes it private, or when what opens it is an incident that shows on none itself. A page that
/// the reader may not read keeps its place without its name. OneUptime AI is told the same.
#[tokio::test]
async fn the_card_says_on_which_status_pages_an_incident_episode_shows() -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    let world = &shop.site.world;
    let storefront = Uuid::new_v4();
    run(
        &world.pool,
        r#"INSERT INTO "MonitorGroup" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Storefront', 'storefront')"#,
        &[storefront, PROJECT],
    )
    .await?;
    run(
        &world.pool,
        r#"INSERT INTO "MonitorGroupResource" ("version", "projectId", "monitorGroupId", "monitorId")
           VALUES (1, $1, $2, $3)"#,
        &[PROJECT, storefront, shop.monitor],
    )
    .await?;
    let both = shop.status_page("Both", [true, true], None).await?;
    let episodes = shop
        .status_page("Episodes", [false, true], Some(storefront))
        .await?;
    let incidents = shop.status_page("Incidents", [true, false], None).await?;
    shop.status_page("Neither", [false, false], None).await?;
    let of_incident =
        json!([{ "id": both, "name": "Both" }, { "id": incidents, "name": "Incidents" }]);
    let of_episode = json!([
        { "id": both, "name": "Both" },
        {
            "id": episodes,
            "name": "Episodes",
            "groups": [{ "id": storefront, "name": "Storefront" }]
        }
    ]);
    // The pages of what opens at `place` and those of its episode, and whether the episode shows
    // on none because it is private.
    let shown = |card: &Value, place: &str| -> Value {
        let opened = card.pointer(place).cloned().unwrap_or_default();
        let episode = &opened["groupingRule"]["episode"];
        assert!(episode.is_object(), "{place}: {opened}");
        json!([
            opened["statusPages"],
            episode["statusPages"],
            episode["isPrivateOffStatusPages"]
        ])
    };
    let down = "/criteria/0/events/0";
    let slow = "/criteria/1/events/0";
    let declared = "/criteria/1/events/0/declares/incident";
    let owner = shop.site.with(ADA, "ProjectOwner")?;

    // A grouping rule shows its episodes on no page until it is told to.
    let card = shop.site.card(&owner, shop.monitor).await?;
    assert_eq!(shown(&card, down), json!([of_incident, null, null]));

    world
        .change(
            "IncidentGroupingRule",
            shop.groups_incidents,
            json!({ "showEpisodeOnStatusPage": true }),
        )
        .await?;
    let card = shop.site.card(&owner, shop.monitor).await?;
    for incident in [down, declared] {
        let expected = json!([of_incident, of_episode, null]);
        assert_eq!(shown(&card, incident), expected, "{incident}");
    }
    assert_eq!(shown(&card, slow), json!([[], null, null]));
    assert_eq!(card["statusPageIds"], json!([both, incidents]));
    let words = describe_for_model(&card);
    let told =
        "- shows on status pages: \"Both\", \"Episodes\" (through monitor group \"Storefront\")";
    assert!(words.contains(told), "{words}");

    let of_monitors = shop.site.with(BOB, "ReadProjectMonitor")?;
    let card = shop.site.card(&of_monitors, shop.monitor).await?;
    let unnamed = json!([
        { "id": both, "name": "" },
        { "id": episodes, "name": "", "groups": [{ "id": storefront, "name": "" }] }
    ]);
    assert_eq!(shown(&card, down)[1], unnamed);

    // An episode is called after its monitor when its rule has no title for it.
    let of_shop = json!({ "episodeTitlePattern": "shop" });
    let of_shop = add_rule(world, "IncidentEpisodePrivacyRule", "Shop's", of_shop).await?;
    let card = shop.site.card(&owner, shop.monitor).await?;
    assert_eq!(shown(&card, down), json!([of_incident, null, true]));
    let words = describe_for_model(&card);
    let told = "- is private, by an episode privacy rule: it shows on no status page and tells no subscriber";
    assert!(words.contains(told), "{words}");
    world.delete("IncidentEpisodePrivacyRule", of_shop).await?;

    let mut private = opens(Kind::Incident, "private", "Private one", &[]);
    private["isPrivate"] = json!(true);
    let mut internal = opens(Kind::Incident, "internal", "Internal one", &[]);
    internal["showIncidentOnStatusPage"] = json!(false);
    shop.open_only(&[private, internal], &[]).await?;
    let card = shop.site.card(&owner, shop.monitor).await?;
    for incident in [down, "/criteria/0/events/1"] {
        assert_eq!(
            shown(&card, incident),
            json!([[], null, null]),
            "{incident}"
        );
    }
    Ok(())
}

/// A workflow that waits for a change of a monitor is listed where a change of the status starts
/// it: where it watches no field, or the status among others, whatever its fields are set to and
/// though they are stored as text.
#[tokio::test]
async fn the_card_lists_a_workflow_where_a_change_of_the_status_starts_it() -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    let watching = [
        ("nothing", json!({}), true),
        ("no field", json!({ "listen-on": {} }), true),
        (
            "the status",
            json!({ "listen-on": { "currentMonitorStatusId": true } }),
            true,
        ),
        (
            "the status by its name",
            json!({ "listen-on": { "currentMonitorStatus": true } }),
            true,
        ),
        (
            "the status, set to false",
            json!({ "listen-on": { "name": true, "currentMonitorStatusId": false } }),
            true,
        ),
        (
            "the status, as text",
            json!({ "listen-on": r#"{"currentMonitorStatusId":true}"# }),
            true,
        ),
        ("the name", json!({ "listen-on": { "name": true } }), false),
        (
            "the name, set to false",
            json!({ "listen-on": { "name": false } }),
            false,
        ),
        (
            "the name, as text",
            json!({ "listen-on": r#"{"name":true}"# }),
            false,
        ),
    ];
    for (name, arguments, _) in &watching {
        sqlx::query(
            r#"INSERT INTO "Workflow" ("version", "projectId", "name", "slug", "isEnabled",
                   "isArchived", "triggerId", "triggerArguments")
               VALUES (1, $1, $2, $2, TRUE, FALSE, 'monitor-on-update', $3)"#,
        )
        .bind(PROJECT)
        .bind(name)
        .bind(arguments)
        .execute(&shop.site.world.pool)
        .await?;
    }

    let owner = shop.site.with(ADA, "ProjectOwner")?;
    let card = shop.site.card(&owner, shop.monitor).await?;
    let listed: Vec<&str> = card["workflows"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|workflow| workflow["name"].as_str())
        .collect();
    let started: Vec<&str> = watching
        .iter()
        .filter(|(_, _, starts)| *starts)
        .map(|(name, ..)| *name)
        .collect();
    assert_eq!(listed, started);
    Ok(())
}

/// A new episode starts the workflows that wait for one of its kind, and the card lists them beside
/// those of the incident or alert that opens it: none for an episode that a privacy rule for
/// episodes makes private, and those of one that is not though a private record opens it. Of that
/// record who may not read it is told nothing.
#[tokio::test]
async fn the_card_lists_the_workflows_that_a_new_episode_starts() -> TestResult {
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    let world = &shop.site.world;
    for trigger in [
        "incident-on-create",
        "alert-on-create",
        "incident-episode-on-create",
        "incident-episode-on-create-or-update",
        "incident-episode-on-update",
        "alert-episode-on-create",
        "alert-episode-on-create-or-update",
        "alert-episode-on-delete",
    ] {
        sqlx::query(
            r#"INSERT INTO "Workflow" ("version", "projectId", "name", "slug", "isEnabled",
                   "isArchived", "triggerId")
               VALUES (1, $1, $2, $2, TRUE, FALSE, $2)"#,
        )
        .bind(PROJECT)
        .bind(trigger)
        .execute(&world.pool)
        .await?;
    }
    // Each is named after its trigger.
    let started = |card: &Value| -> Vec<Value> {
        let workflows = card["workflows"].as_array().into_iter().flatten();
        workflows
            .map(|workflow| json!([workflow["name"], workflow["trigger"]]))
            .collect()
    };
    let of_records = [
        json!(["incident-on-create", "IncidentCreated"]),
        json!(["alert-on-create", "AlertCreated"]),
    ];
    let of_incident_episodes = [
        json!(["incident-episode-on-create", "IncidentEpisodeCreated"]),
        json!([
            "incident-episode-on-create-or-update",
            "IncidentEpisodeCreated"
        ]),
    ];
    let of_alert_episodes = [
        json!(["alert-episode-on-create", "AlertEpisodeCreated"]),
        json!(["alert-episode-on-create-or-update", "AlertEpisodeCreated"]),
    ];
    let owner = shop.site.with(ADA, "ProjectOwner")?;
    let of_monitors = shop.site.with(BOB, "ReadProjectMonitor")?;

    let card = shop.site.card(&owner, shop.monitor).await?;
    let every = [
        &of_records[..],
        &of_incident_episodes[..],
        &of_alert_episodes[..],
    ]
    .concat();
    assert_eq!(started(&card), every);
    let words = describe_for_model(&card);
    for told in [
        "\"incident-episode-on-create\" (IncidentEpisodeCreated)",
        "\"alert-episode-on-create\" (AlertEpisodeCreated)",
    ] {
        assert!(words.contains(told), "{words}");
    }
    let card = shop.site.card(&of_monitors, shop.monitor).await?;
    let unnamed: Vec<Value> = every.iter().map(|one| json!(["", one[1]])).collect();
    assert_eq!(started(&card), unnamed);

    let of_all = add_rule(world, "IncidentEpisodePrivacyRule", "All", json!({})).await?;
    let card = shop.site.card(&owner, shop.monitor).await?;
    assert_eq!(
        started(&card),
        [&of_records[..], &of_alert_episodes[..]].concat()
    );
    world.delete("IncidentEpisodePrivacyRule", of_all).await?;

    let mut private = opens(Kind::Alert, "private", "Private slow", &[]);
    private["isPrivate"] = json!(true);
    shop.open_only(&[], &[private]).await?;
    let card = shop.site.card(&owner, shop.monitor).await?;
    assert_eq!(started(&card), of_alert_episodes);
    let card = shop.site.card(&of_monitors, shop.monitor).await?;
    assert_eq!(card["criteria"][0]["events"][0]["isHidden"], true, "{card}");
    assert_eq!(started(&card), Vec::<Value>::new());
    add_rule(world, "AlertEpisodePrivacyRule", "All", json!({})).await?;
    let card = shop.site.card(&owner, shop.monitor).await?;
    assert_eq!(started(&card), Vec::<Value>::new());
    Ok(())
}
