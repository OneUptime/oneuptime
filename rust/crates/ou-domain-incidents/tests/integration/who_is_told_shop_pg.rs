//! "When this goes down" of a monitor in a project with a rule of every kind, asked over HTTP on
//! PostgreSQL: every key of the answer, with what the server on Node.js answered about the same
//! project; and whom a monitor that is not saved yet would tell.

use crate::on_call_world::{
    policies_json, Kind, Level, Severity, State, TestResult, ADA, BOB, CAT, DAN, PROJECT,
};
use crate::who_is_told_pg::{add_monitor, object_id};
use crate::who_is_told_readers_pg::{opens, Site, PREVIEW, START};
use axum::http::{Method, StatusCode};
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
        // The server can send email, so a page by email reaches somebody at once.
        run(
            pool,
            r#"INSERT INTO "GlobalConfig" ("_id", "version", "emailServerType", "smtpHost", "smtpPort",
                   "smtpFromEmail", "smtpFromName")
               VALUES ($1, 1, 'Custom SMTP', 'smtp.example.com', 587, 'alerts@example.com', 'OneUptime')
               ON CONFLICT ("_id") DO UPDATE SET
                   "emailServerType" = EXCLUDED."emailServerType", "smtpHost" = EXCLUDED."smtpHost",
                   "smtpPort" = EXCLUDED."smtpPort", "smtpFromEmail" = EXCLUDED."smtpFromEmail",
                   "smtpFromName" = EXCLUDED."smtpFromName""#,
            &[Uuid::nil()],
        )
        .await?;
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

        let rule = |table: &'static str, name: &'static str, mut asks: Value| async move {
            asks["projectId"] = json!(PROJECT);
            asks["name"] = json!(name);
            asks["isEnabled"] = json!(true);
            world.create_row(table, asks).await
        };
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

    /// The episode that the grouping rule `rule` opens, and whom it pages.
    fn episode(&self, kind: &str, rule: Uuid, name: &str) -> Value {
        json!({
            "id": rule,
            "name": name,
            "kind": kind,
            "episodePolicies": [{ "id": self.of_episodes, "name": "Episodes" }],
            "episode": {
                "rules": [],
                "policies": [one_level(self.of_episodes, "Episodes", &[], person(CAT, "Cat Stevens"))]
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
    let project_owners = json!({
        "source": "ProjectOwners", "userNames": ["Ada Lovelace"], "teamNames": []
    });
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
                "owners": project_owners,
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
                        "owners": project_owners,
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

/// The ids of the policies that a drill's preview or start lists.
fn ids_of_policies(list: &Value) -> Value {
    let policies = list.as_array().into_iter().flatten();
    policies.map(|policy| policy["policyId"].clone()).collect()
}

/// A drill of an incident tests the policies that the incident pages, and those of the episode that
/// its grouping rule opens with it.
#[tokio::test]
async fn a_drill_of_an_incident_tests_the_policies_of_the_episode_that_it_opens_too() -> TestResult
{
    let shop = ou_testkit::or_skip!(Shop::new().await?);
    let reader = shop.site.with(ADA, "ProjectOwner")?;
    let drill = json!({ "monitorId": shop.monitor, "eventKey": "down:Incident:shop-down:0" });
    for (uri, list) in [(PREVIEW, "policies"), (START, "runs")] {
        let body = Some(drill.clone());
        let (status, answer) = shop.site.ask(&reader, Method::POST, uri, body).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(
            ids_of_policies(&answer[list]),
            json!([shop.critical, shop.by_rule, shop.of_episodes]),
            "{uri}"
        );
    }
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
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationRule" ("version", "projectId", "name", "eventType",
               "workspaceType", "notificationRule")
           VALUES (1, $1, 'Slowness', 'Alert', 'Slack', $2)"#,
    )
    .bind(PROJECT)
    .bind(json!({
        "shouldPostToExistingChannel": true, "existingChannelNames": "ops",
        "filterCondition": "All",
        "filters": [{
            "checkOn": "Alert State", "conditionType": "Contains Any",
            "value": [Kind::Alert.state(State::Created)],
        }],
    }))
    .execute(&shop.site.world.pool)
    .await?;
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
    let of_episodes = json!([shop.of_episodes]);
    assert_eq!(ids_of_policies(&preview["policies"]), of_episodes);
    let (status, started) = ask(START).await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    assert_eq!(ids_of_policies(&started["runs"]), of_episodes);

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
