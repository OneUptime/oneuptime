//! The monitors linked to a template, and what it says now (#16490). Each has a copy of the
//! template's criteria, and what it watches is its own. Asked through the routes that the
//! Dashboard calls and run by the job they start, on PostgreSQL with the hooks the server has.

use super::leaving_a_project_pg::{Person, TestResult};
use super::template_changes_pg::{not_moved, Acme};
use axum::http::{Method, StatusCode};
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::monitors_probes::{
    MONITOR_NOT_LINKED_MESSAGE, MONITOR_TEMPLATE_MONITOR_UNREACHABLE_MESSAGE,
};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// The address that the template names, as the template of the report does.
const OF_THE_TEMPLATE: &str = "192.168.1.1";
const EVERY_MINUTE: &str = "* * * * *";
const EVERY_FIVE_MINUTES: &str = "*/5 * * * *";

/// What a monitor does: its name, the address it pings, and whether it opens an incident besides
/// the alert.
type Does = (String, String, bool);

fn does(name: &str, address: &str, opens_incident: bool) -> Does {
    (name.to_string(), address.to_string(), opens_incident)
}

/// A project with a template, "Router is offline", that opens an incident and an alert for a
/// router that does not answer. Its monitors were made when it opened an alert alone.
struct Routers {
    acme: Acme,
    template: Uuid,
}

impl Routers {
    async fn start(pool: PgPool) -> TestResult<Self> {
        let routers = Self {
            acme: Acme::start(pool).await?,
            template: Uuid::new_v4(),
        };
        sqlx::query(
            r#"INSERT INTO "MonitorTemplate" ("_id", "version", "projectId", "templateName", "slug",
                   "monitorType", "monitoringInterval", "monitorSteps")
               VALUES ($1, 1, $2, 'Router is offline', $1::text, 'Ping', $3, $4)"#,
        )
        .bind(routers.template)
        .bind(routers.acme.scene.project)
        .bind(EVERY_MINUTE)
        .bind(steps(&[routers.pings(OF_THE_TEMPLATE, true).await?]))
        .execute(routers.pool())
        .await?;
        Ok(routers)
    }

    fn pool(&self) -> &PgPool {
        &self.acme.scene.pool
    }

    /// A step that pings `address`, and opens an alert, or an incident too, if nothing answers.
    async fn pings(&self, address: &str, opens_incident: bool) -> TestResult<Value> {
        let (incident, alert): (Uuid, Uuid) = sqlx::query_as(
            r#"SELECT i."_id", a."_id" FROM "IncidentSeverity" i
               JOIN "AlertSeverity" a ON a."projectId" = i."projectId"
               WHERE i."projectId" = $1"#,
        )
        .bind(self.acme.scene.project)
        .fetch_one(self.pool())
        .await?;
        let opened = |severity: &str, id: Uuid| {
            json!([{
                "id": Uuid::new_v4(), "title": "Offline", "description": "",
                severity: id, "onCallPolicyIds": [],
            }])
        };
        let criteria = json!({
            "id": Uuid::new_v4(),
            "name": "Offline",
            "description": "",
            "filterCondition": "All",
            "filters": [{ "checkOn": "Is Online", "filterType": "False" }],
            "changeMonitorStatus": false,
            "createIncidents": opens_incident,
            "incidents": if opens_incident { opened("incidentSeverityId", incident) } else { json!([]) },
            "createAlerts": true,
            "alerts": opened("alertSeverityId", alert),
        });
        Ok(json!({
            "id": Uuid::new_v4(),
            "monitorDestination": { "_type": "IP", "value": address },
            "monitorCriteria": { "_type": "MonitorCriteria", "value": {
                "monitorCriteriaInstanceArray": [
                    { "_type": "MonitorCriteriaInstance", "value": criteria },
                ],
            } },
        }))
    }

    /// A monitor of the router at `address`, linked to the template.
    async fn router(&self, name: &str, address: &str, opens_incident: bool) -> TestResult<Uuid> {
        let steps = steps(&[self.pings(address, opens_incident).await?]);
        self.monitor(name, steps, EVERY_MINUTE).await
    }

    async fn monitor(&self, name: &str, steps: Value, interval: &str) -> TestResult<Uuid> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "Monitor" ("version", "projectId", "name", "slug", "monitorType",
                   "monitorSteps", "monitoringInterval", "monitorTemplateId",
                   "currentMonitorStatusId")
               SELECT 1, $1, $2, gen_random_uuid()::text, 'Ping', $3, $4, $5, "_id"
               FROM "MonitorStatus" WHERE "projectId" = $1 AND "isOperationalState"
               RETURNING "_id""#,
        )
        .bind(self.acme.scene.project)
        .bind(name)
        .bind(steps)
        .bind(interval)
        .bind(self.template)
        .fetch_one(self.pool())
        .await?)
    }

    /// Takes a monitor off its template, or puts it on `template`, and nothing else.
    async fn puts_on(&self, monitor: Uuid, template: Option<Uuid>) -> TestResult {
        sqlx::query(r#"UPDATE "Monitor" SET "monitorTemplateId" = $2 WHERE "_id" = $1"#)
            .bind(monitor)
            .bind(template)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// What the monitors do, by name.
    async fn do_now(&self) -> TestResult<Vec<Does>> {
        Ok(sqlx::query_as(
            r#"SELECT "name", step #>> '{monitorDestination,value}',
                 (step #>> ('{monitorCriteria,value,monitorCriteriaInstanceArray,0,value,'
                     || 'createIncidents}')::text[])::boolean
               FROM "Monitor", LATERAL (
                 SELECT "monitorSteps" #> '{value,monitorStepsInstanceArray,0,value}'
               ) AS of_monitor(step)
               ORDER BY "name""#,
        )
        .fetch_all(self.pool())
        .await?)
    }

    async fn asks(&self, who: &Person, uri: &str, body: Option<Value>) -> TestResult<Value> {
        let method = if body.is_some() {
            Method::POST
        } else {
            Method::GET
        };
        let uri = format!("/api/monitor-template/{}{uri}", self.template);
        let (status, answer) = self.acme.scene.ask(who, method, &uri, body).await?;
        assert_eq!(status, StatusCode::OK, "{uri}: {answer}");
        Ok(answer)
    }

    /// What the template's page is told: how many monitors are linked, and the number and the
    /// names of those that differ in their criteria, and in how often they are checked.
    async fn differing(&self, who: &Person) -> TestResult<Value> {
        let mut told = self.asks(who, "/differences", None).await?;
        for part in ["criteria", "interval"] {
            let monitors = told[part]["monitors"].as_array().cloned();
            let names = monitors.unwrap_or_default().into_iter();
            told[part]["monitors"] = names.map(|mut monitor| monitor["name"].take()).collect();
        }
        Ok(told)
    }

    /// Somebody has the template's linked monitors synced: what came of it.
    async fn syncs(&self, who: &Person, fields: &[&str], more: Value) -> TestResult<Value> {
        let change = self.starts_a_sync(who, fields, more).await?;
        self.acme.runs(who, &change).await
    }

    async fn starts_a_sync(
        &self,
        who: &Person,
        fields: &[&str],
        more: Value,
    ) -> TestResult<String> {
        let mut sync = json!({ "fields": fields });
        if let (Some(sync), Value::Object(more)) = (sync.as_object_mut(), more) {
            sync.extend(more);
        }
        let settings = json!({ "kind": "link", "sync": sync });
        let asked = json!({
            "monitorTemplateId": self.template,
            "allLinkedToTemplate": true,
            "settings": settings,
        });
        self.acme.starts(who, asked).await
    }

    /// Somebody who reads every template, and works with the monitors that carry their label: this
    /// one.
    async fn somebody_for(&self, monitor: Uuid) -> TestResult<Person> {
        let label = self.acme.label().await?;
        sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#)
            .bind(monitor)
            .bind(label)
            .execute(self.pool())
            .await?;
        let teams = [
            self.acme.scene.team("ReadMonitorTemplate").await?,
            self.acme.team_for(label, "ReadProjectMonitor").await?,
            self.acme.team_for(label, "EditProjectMonitor").await?,
        ];
        Ok(self.acme.scene.person(false, &teams).await?.0)
    }
}

fn steps(steps: &[Value]) -> Value {
    let steps = steps.iter();
    let steps: Value = steps
        .map(|step| json!({ "_type": "MonitorStep", "value": step }))
        .collect();
    json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": steps } })
}

/// The monitors open an alert and no incident, and their template says to open both: its page says
/// how many of them there are and names the first, and the page of each says so of itself. A
/// monitor that checks an address of its own does as the template says.
#[tokio::test]
async fn a_template_says_which_of_its_monitors_differ() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let routers = Routers::start(pool).await?;
    let owner = &routers.acme.owner;
    let nothing = json!({ "count": 0, "monitors": [] });
    assert_eq!(
        routers.differing(owner).await?,
        json!({ "linkedMonitors": 0, "criteria": nothing, "interval": nothing })
    );

    let athens = routers.router("Athens", "10.0.0.1", true).await?;
    let mut behind = Vec::new();
    for (at, name) in ["Quito", "Lima", "Oslo", "Berlin", "Rome", "Turin"]
        .into_iter()
        .enumerate()
    {
        let address = format!("10.0.1.{at}");
        behind.push(routers.router(name, &address, false).await?);
    }
    let in_step = steps(&[routers.pings("10.0.0.2", true).await?]);
    let zagreb = routers.monitor("Zagreb", in_step, EVERY_FIVE_MINUTES);
    let zagreb = zagreb.await?;
    let of_another = routers.router("Vienna", "10.0.0.3", false).await?;
    routers.puts_on(of_another, None).await?;

    assert_eq!(
        routers.differing(owner).await?,
        json!({
            "linkedMonitors": 8,
            "criteria": { "count": 6, "monitors": ["Berlin", "Lima", "Oslo", "Quito", "Rome"] },
            "interval": { "count": 1, "monitors": ["Zagreb"] },
        })
    );
    for (monitor, criteria, interval) in [
        (athens, false, false),
        (behind[0], true, false),
        (zagreb, false, true),
    ] {
        let uri = format!("/differences/{monitor}");
        assert_eq!(
            routers.asks(owner, &uri, None).await?,
            json!({ "criteria": criteria, "interval": interval })
        );
    }

    // Whoever reads one of the monitors is told of that one.
    let somebody = routers.somebody_for(behind[0]).await?;
    assert_eq!(
        routers.differing(&somebody).await?,
        json!({
            "linkedMonitors": 1,
            "criteria": { "count": 1, "monitors": ["Quito"] },
            "interval": nothing,
        })
    );
    for (who, monitor, refusal) in [
        (owner, of_another, MONITOR_NOT_LINKED_MESSAGE),
        (
            &somebody,
            behind[1],
            MONITOR_TEMPLATE_MONITOR_UNREACHABLE_MESSAGE,
        ),
    ] {
        let uri = format!(
            "/api/monitor-template/{}/differences/{monitor}",
            routers.template
        );
        let (status, answer) = routers.acme.scene.ask(who, Method::GET, &uri, None).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(answer["message"], refusal);
    }
    Ok(())
}

/// One sync brings the incident to every monitor that opens an alert alone, and leaves each its own
/// address. A monitor that does as the template says already is not written. One that left the
/// template since stays as it is, and so does one with steps of which nobody can tell which is the
/// template's: the change names both, with why.
#[tokio::test]
async fn a_sync_brings_the_criteria_and_leaves_each_monitor_what_it_watches() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let routers = Routers::start(pool).await?;
    let owner = &routers.acme.owner;
    routers.router("Athens", "10.0.0.1", true).await?;
    routers.router("Berlin", "10.0.0.2", false).await?;
    let left = routers.router("Lima", "10.0.0.3", false).await?;
    routers.router("Oslo", "10.0.0.4", false).await?;
    let two = steps(&[
        routers.pings("10.0.0.5", false).await?,
        routers.pings("10.0.0.6", false).await?,
    ]);
    let two = routers.monitor("Rome", two, EVERY_FIVE_MINUTES).await?;

    let change = routers.starts_a_sync(owner, &["monitorSteps"], json!({}));
    let change = change.await?;
    routers.puts_on(left, None).await?;
    let done = routers.acme.runs(owner, &change).await?;
    let sync = json!({ "fields": ["monitorSteps"], "keepOwnTargets": true });
    assert_eq!(done["settings"]["sync"], sync, "{done}");
    let counted = ["total", "changed", "unchanged", "skipped"].map(|of| &done["progress"][of]);
    assert_eq!(counted, [5, 2, 1, 2], "{done}");
    let left_out = |id: Uuid, name: &str, reason: &str| {
        json!({
            "monitorId": id, "monitorName": name, "outcome": "skipped", "reason": reason,
        })
    };
    let mut named = not_moved(&done);
    named.sort_by_key(|line| line["monitorName"].to_string());
    assert_eq!(
        named,
        [
            left_out(left, "Lima", "Not linked to the template any more."),
            left_out(
                two,
                "Rome",
                "Cannot preserve fields because a template step cannot be matched to an existing \
                 monitor step. Match step IDs, or use a single-step template with a single-step \
                 monitor.",
            ),
        ]
    );
    assert_eq!(
        routers.do_now().await?,
        [
            does("Athens", "10.0.0.1", true),
            does("Berlin", "10.0.0.2", true),
            does("Lima", "10.0.0.3", false),
            does("Oslo", "10.0.0.4", true),
            does("Rome", "10.0.0.5", false),
        ]
    );
    let versions: Vec<(String, i32)> = sqlx::query_as(
        r#"SELECT "name", "version" FROM "Monitor" WHERE "version" > 1 ORDER BY "name""#,
    )
    .fetch_all(routers.pool())
    .await?;
    assert_eq!(
        versions,
        [("Berlin".to_string(), 2), ("Oslo".to_string(), 2)]
    );

    // The interval was not asked for. It is what is left to sync, with the monitor left out.
    assert_eq!(
        routers.differing(owner).await?,
        json!({
            "linkedMonitors": 4,
            "criteria": { "count": 1, "monitors": ["Rome"] },
            "interval": { "count": 1, "monitors": ["Rome"] },
        })
    );
    let interval = ["monitoringInterval", "minimumProbeAgreement"];
    let done = routers.syncs(owner, &interval, json!({})).await?;
    let counted = ["total", "changed", "unchanged"].map(|of| &done["progress"][of]);
    assert_eq!(counted, [4, 1, 3], "{done}");
    let told = routers.differing(owner).await?;
    assert_eq!(told["interval"]["count"], 0, "{told}");
    assert_eq!(told["criteria"]["count"], 1, "{told}");
    Ok(())
}

/// The template's address reaches its monitors when a sync says so. The two routes that sync at
/// once write it unless they are told not to, as they did before they could be.
#[tokio::test]
async fn a_sync_writes_the_templates_address_when_it_is_told_to() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let routers = Routers::start(pool).await?;
    let owner = &routers.acme.owner;
    let athens = routers.router("Athens", "10.0.0.1", false).await?;
    routers.router("Berlin", "10.0.0.2", false).await?;

    let fields = json!(["monitorSteps"]);
    let kept = json!({ "fields": fields, "keepOwnTargets": true });
    let to_one = format!("/sync-to-monitor/{athens}");
    routers.asks(owner, &to_one, Some(kept.clone())).await?;
    assert_eq!(
        routers.do_now().await?,
        [
            does("Athens", "10.0.0.1", true),
            does("Berlin", "10.0.0.2", false)
        ]
    );
    let to_all = "/sync-to-linked-monitors";
    routers.asks(owner, to_all, Some(kept)).await?;
    assert_eq!(
        routers.do_now().await?,
        [
            does("Athens", "10.0.0.1", true),
            does("Berlin", "10.0.0.2", true)
        ]
    );

    let as_before = json!({ "fields": fields });
    routers.asks(owner, &to_one, Some(as_before)).await?;
    assert_eq!(
        routers.do_now().await?,
        [
            does("Athens", OF_THE_TEMPLATE, true),
            does("Berlin", "10.0.0.2", true)
        ]
    );
    // By the template's address alone a monitor does not differ, so a change that is to write it
    // looks at the address too.
    let taken = json!({ "keepOwnTargets": false });
    let done = routers.syncs(owner, &["monitorSteps"], taken).await?;
    let counted = ["changed", "unchanged"].map(|of| &done["progress"][of]);
    assert_eq!(counted, [1, 1], "{done}");
    assert_eq!(
        routers.do_now().await?,
        [
            does("Athens", OF_THE_TEMPLATE, true),
            does("Berlin", OF_THE_TEMPLATE, true)
        ]
    );
    Ok(())
}

/// Labels and custom fields reach the monitors as the routes that sync at once bring them: the
/// template's labels in place of a monitor's own, and what the template fills in of the custom
/// fields. What was not asked for stays as it is.
#[tokio::test]
async fn a_sync_brings_labels_and_custom_fields() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let routers = Routers::start(pool).await?;
    let owner = &routers.acme.owner;
    let athens = routers.router("Athens", "10.0.0.1", false).await?;
    let label = routers.acme.label().await?;
    sqlx::query(
        r#"INSERT INTO "MonitorTemplateLabel" ("monitorTemplateId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(routers.template)
    .bind(label)
    .execute(routers.pool())
    .await?;
    sqlx::raw_sql(
        r#"INSERT INTO "MonitorCustomField" ("version", "projectId", "name", "customFieldType")
             SELECT 1, "_id", unnest(ARRAY['Vendor', 'Rack']), 'Text' FROM "Project";
           UPDATE "MonitorTemplate" SET "customFields" = '{"Vendor": "Cisco", "Rack": ""}';
           UPDATE "Monitor" SET "customFields" = '{"Vendor": "Dell", "Rack": "R4"}'"#,
    )
    .execute(routers.pool())
    .await?;

    for changed in [1, 0] {
        let fields = ["labels", "customFields"];
        let done = routers.syncs(owner, &fields, json!({})).await?;
        assert_eq!(done["progress"]["changed"], changed, "{done}");
        let has: (Vec<Uuid>, Value) = sqlx::query_as(
            r#"SELECT ARRAY(SELECT "labelId" FROM "MonitorLabel" WHERE "monitorId" = "_id"),
                 "customFields"
               FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(athens)
        .fetch_one(routers.pool())
        .await?;
        let filled_in = json!({ "Vendor": "Cisco", "Rack": "R4" });
        assert_eq!(has, (vec![label], filled_in));
    }
    assert_eq!(routers.do_now().await?, [does("Athens", "10.0.0.1", false)]);
    Ok(())
}

/// A monitor that is linked to a template with its criteria, alone or with others, checks what it
/// checked: the dialog names the criteria, the interval and the probe agreement, and no address.
#[tokio::test]
async fn a_monitor_that_is_linked_to_a_template_keeps_what_it_watches() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let routers = Routers::start(pool).await?;
    let owner = &routers.acme.owner;
    let mut monitors = Vec::new();
    for (name, address) in [("Athens", "10.0.0.1"), ("Berlin", "10.0.0.2")] {
        let monitor = routers.router(name, address, false).await?;
        routers.puts_on(monitor, None).await?;
        monitors.push(monitor);
    }

    let link = format!("/link-monitor/{}", monitors[0]);
    let with_settings = json!({ "applyTemplateSettings": true });
    routers.asks(owner, &link, Some(with_settings)).await?;
    let asked = json!({
        "monitorTemplateId": routers.template,
        "monitorIds": [monitors[1]],
        "settings": { "kind": "link", "applyTemplateSettings": true },
    });
    let change = routers.acme.starts(owner, asked).await?;
    let done = routers.acme.runs(owner, &change).await?;
    assert_eq!(done["progress"]["changed"], 1, "{done}");
    assert_eq!(
        routers.do_now().await?,
        [
            does("Athens", "10.0.0.1", true),
            does("Berlin", "10.0.0.2", true)
        ]
    );
    Ok(())
}

/// What a sync is not: a way to unlink, a move of an auto import rule's monitors, or a write of
/// anything that a template does not have.
#[tokio::test]
async fn a_change_that_cannot_sync_is_refused() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let routers = Routers::start(pool).await?;
    routers.router("Athens", "10.0.0.1", false).await?;
    let acme = &routers.acme;
    let sync = json!({ "fields": ["monitorSteps"] });
    for (asked, refusal) in [
        (
            json!({ "settings": { "kind": "unlink", "sync": sync } }),
            "A change either unlinks a template's monitors or syncs them, not both.",
        ),
        (
            json!({ "autoImportRuleId": acme.cameras, "settings": { "kind": "link", "sync": sync } }),
            "Only a change that links monitors to a template can move an auto import rule's \
             monitors.",
        ),
        (
            json!({ "settings": { "kind": "link", "sync": { "fields": ["name"] } } }),
            "A monitor template cannot sync \"name\". Choose from the template sync settings the \
             template offers, then save again.",
        ),
    ] {
        let mut asked = asked;
        asked["monitorTemplateId"] = json!(routers.template);
        asked["allLinkedToTemplate"] = json!(true);
        let uri = "/api/monitor-template-change/start";
        let (status, answer) = acme
            .scene
            .ask(&acme.owner, Method::POST, uri, Some(asked))
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(answer["message"], refusal);
    }
    let started: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "MonitorTemplateChange""#)
        .fetch_one(routers.pool())
        .await?;
    assert_eq!(started, 0);
    Ok(())
}

/// An alert policy says since when its monitors run its template as it is now: once a sync reached
/// all of the template's monitors, and not after one that somebody asked for who reads one of them.
#[tokio::test]
async fn a_policy_is_synced_once_all_monitors_of_its_template_are() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let routers = Routers::start(pool).await?;
    let athens = routers.router("Athens", "10.0.0.1", false).await?;
    routers.router("Berlin", "10.0.0.2", false).await?;
    sqlx::query(
        r#"INSERT INTO "NetworkAlertPolicy" ("version", "projectId", "name", "isEnabled",
               "monitorTemplateId", "scope")
           VALUES (1, $1, 'Every Router', TRUE, $2, '{}')"#,
    )
    .bind(routers.acme.scene.project)
    .bind(routers.template)
    .execute(routers.pool())
    .await?;
    let somebody = routers.somebody_for(athens).await?;
    for (who, changed, is_synced) in [(&somebody, 1, false), (&routers.acme.owner, 1, true)] {
        let done = routers.syncs(who, &["monitorSteps"], json!({})).await?;
        assert_eq!(done["progress"]["changed"], changed, "{done}");
        let says: bool = sqlx::query_scalar(
            r#"SELECT "templateSyncedAt" IS NOT NULL FROM "NetworkAlertPolicy""#,
        )
        .fetch_one(routers.pool())
        .await?;
        assert_eq!(says, is_synced);
    }
    Ok(())
}
