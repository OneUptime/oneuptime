//! Monitors and their templates on the whole server: a person gives monitors another template over
//! the API, and a network alert policy moves its own.

use super::{with, Network};
use crate::support::{get, on_a_stack_of_its_own, post_json, Answer, TestResult};
use axum::Router;
use ou_app::core_domain;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// The recorded poll of a device that does not answer.
const DOWN: &str = "a device that is only pinged does not answer";

/// What a monitor has of a template: the template itself, the name of its criterion, how often the
/// monitor is checked, and how many probes must agree.
type Runs = (Option<Uuid>, String, Option<String>, Option<i32>);

fn runs(template: Option<Uuid>, criterion: &str, more: Option<(&str, i32)>) -> Runs {
    let (interval, agreement) = more.unzip();
    let interval = interval.map(str::to_string);
    (template, criterion.to_string(), interval, agreement)
}

/// The API as the owner of a network's project uses it, signed in.
pub(super) struct Api {
    pub(super) network: Network,
    routes: Router,
    authorization: String,
    project: String,
}

impl Api {
    pub(super) async fn open() -> TestResult<Option<Self>> {
        let Some(network) = Network::open().await? else {
            return Ok(None);
        };
        let project = network.project.to_string();
        let owner = network.owner.user_id.clone().ok_or("the project's owner")?;
        let auth = InMemoryAuthResolver::new("templates-secret");
        auth.add_project(ProjectAuthState {
            project_id: project.clone(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        auth.set_user_global_permissions(
            owner.clone(),
            UserGlobalAccessPermission {
                project_ids: vec![project.clone()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        auth.set_user_tenant_permissions(
            owner.clone(),
            project.clone(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let token = auth.sign_user_jwt(&UserSessionClaims {
            user_id: owner,
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?;
        let server = &network.composition;
        let state = core_domain::state(
            &server.config,
            &server.env,
            &server.datastores,
            &server.database,
            &server.edition,
            Arc::new(auth),
            server.datastores.app_cache(),
        );
        Ok(Some(Self {
            routes: ou_domain_core::build_router(state),
            authorization: format!("Bearer {token}"),
            project,
            network,
        }))
    }

    fn headers(&self) -> [(&str, &str); 2] {
        [
            ("authorization", &self.authorization),
            ("tenantid", &self.project),
        ]
    }

    fn answered(path: &str, answer: &Answer) -> TestResult<Value> {
        assert_eq!(answer.status, 200, "{path}: {}", answer.body);
        Ok(serde_json::from_str(&answer.body)?)
    }

    pub(super) async fn post(&self, path: &str, body: Value) -> TestResult<Value> {
        let url = format!("/api{path}");
        let answer = post_json(&self.routes, &url, &body, &self.headers()).await?;
        Self::answered(path, &answer)
    }

    async fn get(&self, path: &str) -> TestResult<Value> {
        let answer = get(&self.routes, &format!("/api{path}"), &self.headers()).await?;
        Self::answered(path, &answer)
    }

    /// The change of template `change`, as its page follows it.
    async fn change(&self, change: &str) -> TestResult<Value> {
        let path = format!("/monitor-template-change/change/{change}?lines=all");
        Ok(self.get(&path).await?["change"].take())
    }

    /// Gives the monitors that `of` names `template` with its settings, all at once, and answers
    /// with the change once it is done.
    async fn moved_to(&self, template: Uuid, of: Value) -> TestResult<Value> {
        let settings = json!({ "kind": "link", "applyTemplateSettings": true });
        self.changed(with(
            json!({ "monitorTemplateId": template, "settings": settings }),
            of,
        ))
        .await
    }

    /// Starts a change of many monitors, and answers with it once it is done.
    async fn changed(&self, body: Value) -> TestResult<Value> {
        let started = self.post("/monitor-template-change/start", body).await?;
        self.network.settled().await?;
        let id = started["change"]["id"].as_str().ok_or("no change")?;
        self.change(id).await
    }

    /// A template for monitors of network devices. Its criterion has its name, and opens an
    /// incident of that name for a device that does not answer its pings.
    async fn template(&self, name: &str, more: Value) -> TestResult<Uuid> {
        let steps = self.network.device_steps(None, name, is_down()).await?;
        let template = json!({
            "templateName": name, "templateDescription": name,
            "monitorType": "Network Device", "monitorSteps": steps,
        });
        self.network
            .create("MonitorTemplate", with(template, more))
            .await
    }

    async fn label(&self, name: &str) -> TestResult<Uuid> {
        let label = json!({ "name": name, "color": "#000000" });
        self.network.create("Label", label).await
    }

    /// A template that brings labels, defaults of custom fields, an interval and an agreement.
    async fn template_with_everything(&self, name: &str) -> TestResult<Uuid> {
        for name in ["Vendor", "Rack"] {
            let field = json!({ "name": name, "customFieldType": "Text" });
            self.network.create("MonitorCustomField", field).await?;
        }
        let label = self.label("Of the template").await?;
        let more = json!({
            "labels": [label], "customFields": { "Vendor": "to be filled in" },
            "monitoringInterval": "*/10 * * * *", "minimumProbeAgreement": 1,
        });
        self.template(name, more).await
    }

    /// The one monitor that was made for `device`.
    async fn monitor_of(&self, device: Uuid) -> TestResult<Uuid> {
        let made: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Monitor" WHERE "autoProvisionedNetworkDeviceId" = $1"#,
        )
        .bind(device)
        .fetch_all(self.network.pool())
        .await?;
        match made.as_slice() {
            [monitor] => Ok(*monitor),
            _ => Err(format!("a device has {} monitors", made.len()).into()),
        }
    }

    /// What a monitor keeps when it gets another template.
    async fn own(&self, monitor: Uuid) -> TestResult<Value> {
        let own = sqlx::query_scalar(
            r#"SELECT jsonb_build_object(
                 'name', m."name", 'description', m."description",
                 'customFields', m."customFields",
                 'labels', ARRAY(SELECT l."name" FROM "MonitorLabel" ml
                                 JOIN "Label" l ON l."_id" = ml."labelId"
                                 WHERE ml."monitorId" = m."_id" ORDER BY l."name"),
                 'owners', ARRAY(SELECT "userId" FROM "MonitorOwnerUser"
                                 WHERE "monitorId" = m."_id"),
                 'history', ARRAY(SELECT "_id" FROM "MonitorStatusTimeline"
                                  WHERE "monitorId" = m."_id" ORDER BY "_id"))
               FROM "Monitor" m WHERE m."_id" = $1"#,
        )
        .bind(monitor)
        .fetch_one(self.network.pool())
        .await?;
        Ok(own)
    }

    async fn runs(&self, monitor: Uuid) -> TestResult<Runs> {
        let runs = sqlx::query_as(
            r#"SELECT "monitorTemplateId",
                 "monitorSteps" #>> ('{value,monitorStepsInstanceArray,0,value,monitorCriteria,'
                   || 'value,monitorCriteriaInstanceArray,0,value,name}')::text[],
                 "monitoringInterval", "minimumProbeAgreement"
               FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(monitor)
        .fetch_one(self.network.pool())
        .await?;
        Ok(runs)
    }

    /// How many alerts a monitor opened.
    async fn alerts_of(&self, monitor: Uuid) -> TestResult<i64> {
        let alerts = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Alert" WHERE "monitorId" = $1"#)
            .bind(monitor)
            .fetch_one(self.network.pool())
            .await?;
        Ok(alerts)
    }

    /// What the resolved incidents of a monitor say of why they were.
    async fn why_resolved(&self, monitor: Uuid) -> TestResult<Vec<String>> {
        let why = sqlx::query_scalar(
            r#"SELECT t."rootCause" FROM "IncidentStateTimeline" t
               JOIN "IncidentState" s ON s."_id" = t."incidentStateId" AND s."isResolvedState"
               JOIN "IncidentMonitor" im ON im."incidentId" = t."incidentId"
               WHERE im."monitorId" = $1"#,
        )
        .bind(monitor)
        .fetch_all(self.network.pool())
        .await?;
        Ok(why)
    }

    /// Which of `monitors` are left, and whether each is paused.
    async fn paused(&self, monitors: &[Uuid]) -> TestResult<Vec<bool>> {
        let paused = sqlx::query_scalar(
            r#"SELECT m."disableActiveMonitoring" FROM unnest($1::uuid[]) WITH ORDINALITY o("id", "at")
               JOIN "Monitor" m ON m."_id" = o."id" ORDER BY o."at""#,
        )
        .bind(monitors)
        .fetch_all(self.network.pool())
        .await?;
        Ok(paused)
    }

    /// Whether the policy says that its monitors run its template.
    async fn is_synced(&self, policy: Uuid) -> TestResult<bool> {
        let is_synced = sqlx::query_scalar(
            r#"SELECT "templateSyncedAt" IS NOT NULL FROM "NetworkAlertPolicy" WHERE "_id" = $1"#,
        )
        .bind(policy)
        .fetch_one(self.network.pool())
        .await?;
        Ok(is_synced)
    }

    async fn not_synced(&self, policy: Uuid) -> TestResult {
        sqlx::query(
            r#"UPDATE "NetworkAlertPolicy" SET "templateSyncedAt" = NULL WHERE "_id" = $1"#,
        )
        .bind(policy)
        .execute(self.network.pool())
        .await?;
        Ok(())
    }

    /// Leaves a change that is done as a server does that is stopped after the first of its
    /// monitors, with the second still on `template`, which is returned.
    async fn cut_short(&self, change: &str, template: Uuid) -> TestResult<Uuid> {
        let second = sqlx::query_scalar(
            r#"WITH "cut" AS (
                 UPDATE "MonitorTemplateChange"
                 SET "status" = 'Running', "completedAt" = NULL, "resumeCount" = 0,
                     "updatedAt" = now(),
                     "results" = jsonb_build_object('processedCount', 1, 'lines',
                                   jsonb_build_array("results" #> '{lines,0}')),
                     "progress" = "progress" || '{"processed": 1, "changed": 1}'
                 WHERE "_id"::text = $1 RETURNING "results", ("monitorIds"->>1)::uuid AS "second")
               UPDATE "Monitor" m SET "monitorTemplateId" = $2 FROM "cut"
               WHERE m."_id" = "cut"."second" RETURNING m."_id""#,
        )
        .bind(change)
        .bind(template)
        .fetch_one(self.network.pool())
        .await?;
        Ok(second)
    }

    /// The sweep finds that nothing was heard of `change` for some minutes.
    async fn sweep(&self, change: &str) -> TestResult {
        sqlx::query(
            r#"UPDATE "MonitorTemplateChange" SET "updatedAt" = now() - interval '6 minutes'
               WHERE "_id"::text = $1"#,
        )
        .bind(change)
        .execute(self.network.pool())
        .await?;
        self.network
            .run("MonitorTemplate:SweepTemplateChanges")
            .await
    }
}

fn is_down() -> Value {
    json!({ "checkOn": "Device Is Reachable (ICMP)", "filterType": "False" })
}

/// Issue #17360: a monitor that gets another template, by itself, with others or with the auto
/// import rule that made it, takes the template's criteria, interval and probe agreement and keeps
/// what is its own. Its open incident is resolved and says why. The template's labels are copied
/// when a person asks for them. Issue #17776: the incidents of monitors that are unlinked in the
/// background are counted and say why they were resolved too.
#[test]
fn a_monitor_that_gets_another_template_keeps_what_is_its_own() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(api) = Api::open().await? else {
            return Ok(());
        };
        let network = &api.network;
        let first = api.template("First", json!({})).await?;
        let second = api.template_with_everything("Second").await?;
        let labels = [
            api.label("Payments").await?,
            api.label("Shop Berlin").await?,
        ];
        let addresses = [
            "10.60.0.1",
            "10.60.0.2",
            "10.60.0.3",
            "10.60.0.4",
            "10.60.0.5",
        ];
        let (mut devices, mut monitors) = (Vec::new(), Vec::new());
        for (at, address) in addresses.into_iter().enumerate() {
            let device = network.device(address, json!({})).await?;
            let steps = network
                .device_steps(Some(device), "First", is_down())
                .await?;
            let monitor = json!({
                "name": address, "description": "The till", "labels": labels,
                "customFields": { "Vendor": "Dell", "Rack": "R4 / U12" },
                "monitorType": "Network Device", "monitorSteps": steps, "monitorTemplateId": first,
            });
            let of_the_rule = if at < 3 {
                json!({})
            } else {
                json!({ "autoProvisionedNetworkDeviceId": device })
            };
            let monitor = network.create("Monitor", with(monitor, of_the_rule));
            let monitor = monitor.await?;
            let owner = json!({ "monitorId": monitor, "userId": network.owner.user_id });
            network.create("MonitorOwnerUser", owner).await?;
            devices.push(device);
            monitors.push(monitor);
        }
        // The rule comes last, and finds the devices it would have imported (#22124).
        let rule = json!({
            "name": "Shops", "ipMatchTarget": "10.60.0.0/24", "monitorTemplateId": first,
        });
        let rule = network.create("NetworkDeviceAutoImportRule", rule).await?;
        network.found(&["10.60.0.4", "10.60.0.5"]).await?;
        network
            .run("NetworkDeviceDiscovery:ProcessAutoImportRules")
            .await?;
        let is_done = r#""autoImportProcessedAt" IS NOT NULL"#;
        network.first("NetworkDeviceDiscoveryScan", is_done).await?;
        network.poll(&devices, DOWN).await?;
        let mut before = Vec::new();
        for monitor in &monitors {
            before.push(api.own(*monitor).await?);
        }

        let link = format!("/monitor-template/{second}/link-monitor/{}", monitors[0]);
        let linked = api.post(&link, json!({ "applyTemplateSettings": true }));
        let resolved_one = json!({
            "outcome": "changed", "resolvedIncidentCount": 1, "resolvedAlertCount": 0,
        });
        assert_eq!(linked.await?, resolved_one);
        for of in [
            json!({ "monitorIds": &monitors[1..3] }),
            json!({ "autoImportRuleId": rule }),
        ] {
            let change = api.moved_to(second, of).await?;
            let progress = &change["progress"];
            assert_eq!(progress["changed"], 2, "{change}");
            assert_eq!(progress["resolvedIncidents"], 2, "{change}");
        }
        network
            .first(
                "NetworkDeviceAutoImportRule",
                &format!(r#""monitorTemplateId" = '{second}'"#),
            )
            .await?;

        network.poll(&devices, DOWN).await?;
        for ((monitor, own), name) in monitors.iter().zip(before).zip(addresses) {
            assert_eq!(api.own(*monitor).await?, own);
            let of_second = runs(Some(second), "Second", Some(("*/10 * * * *", 1)));
            assert_eq!(api.runs(*monitor).await?, of_second);
            let why = api.why_resolved(*monitor).await?;
            let linked = format!("The monitor **{name}** was linked to the template **Second**");
            assert!(
                matches!(&why[..], [why] if why.starts_with(&linked)),
                "{why:?}"
            );
            assert_eq!(network.incidents_of(*monitor).await?, ["First", "Second"]);
        }

        let sync = format!("/monitor-template/{second}/sync-to-monitor/{}", monitors[0]);
        api.post(&sync, json!({})).await?;
        let of_template = json!(["Of the template"]);
        assert_eq!(api.own(monitors[0]).await?["labels"], of_template);
        let own_labels = json!(["Payments", "Shop Berlin"]);
        assert_eq!(api.own(monitors[1]).await?["labels"], own_labels);
        let sync = format!("/monitor-template/{second}/sync-to-linked-monitors");
        api.post(&sync, json!({ "fields": ["labels"] })).await?;
        for monitor in &monitors {
            let own = api.own(*monitor).await?;
            assert_eq!(own["labels"], of_template);
            assert_eq!(own["customFields"]["Vendor"], "Dell");
        }

        let settings = json!({ "kind": "unlink", "clearTemplateSettings": true });
        let change = json!({ "monitorIds": &monitors[1..3], "settings": settings });
        let change = api.changed(change).await?;
        assert_eq!(change["progress"]["resolvedIncidents"], 2, "{change}");
        for (monitor, name) in monitors.iter().zip(addresses).skip(1).take(2) {
            let why = api.why_resolved(*monitor).await?;
            let unlinked =
                format!("The monitor **{name}** was unlinked from the template **Second**");
            assert!(why.iter().any(|why| why.starts_with(&unlinked)), "{why:?}");
        }
        Ok(())
    })
}

/// Issue #16490: a template that opens an alert is made to open an incident as well. Its monitors
/// have copies of it from before, and go on opening an alert alone. The template says how many of
/// them differ, and a sync of them all, in the background, brings the incident.
#[test]
fn the_monitors_of_a_template_open_its_incident_once_they_are_synced() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(api) = Api::open().await? else {
            return Ok(());
        };
        let network = &api.network;
        let alert = json!({ "createAlerts": true, "alerts": [{
            "id": Uuid::new_v4(), "title": "Down", "description": "Down",
            "alertSeverityId": network.first("AlertSeverity", "TRUE").await?,
            "autoResolveAlert": true, "onCallPolicyIds": [],
        }] });
        let incident = json!({ "createIncidents": true, "incidents": [{
            "id": Uuid::new_v4(), "title": "Down", "description": "Down",
            "incidentSeverityId": network.first("IncidentSeverity", "TRUE").await?,
            "autoResolveIncident": true, "onCallPolicyIds": [],
        }] });
        let step = |device: Value| json!({ "networkDeviceMonitor": { "networkDeviceId": device } });
        let steps = network.steps("Down", step(Value::Null), is_down(), alert.clone());
        let template = json!({
            "templateName": "Shops", "templateDescription": "Shops",
            "monitorType": "Network Device", "monitorSteps": steps.await?,
        });
        let template = network.create("MonitorTemplate", template).await?;
        let (mut devices, mut monitors) = (Vec::new(), Vec::new());
        for address in ["10.63.0.1", "10.63.0.2"] {
            let device = network.device(address, json!({})).await?;
            let steps = network.steps("Down", step(json!(device)), is_down(), alert.clone());
            let monitor = json!({
                "name": address, "monitorType": "Network Device", "monitorSteps": steps.await?,
                "monitorTemplateId": template,
            });
            monitors.push(network.create("Monitor", monitor).await?);
            devices.push(device);
        }
        let differing = format!("/monitor-template/{template}/differences");
        assert_eq!(api.get(&differing).await?["criteria"]["count"], 0);

        let both = with(alert, incident);
        let both = network.steps("Down", step(Value::Null), is_down(), both);
        let edited = json!({ "monitorSteps": both.await? });
        network
            .update("MonitorTemplate", &[template], edited)
            .await?;
        assert_eq!(api.get(&differing).await?["criteria"]["count"], 2);
        network.poll(&devices, DOWN).await?;
        for monitor in &monitors {
            assert_eq!(api.alerts_of(*monitor).await?, 1);
            assert_eq!(network.incidents_of(*monitor).await?, [""; 0]);
        }

        let sync = json!({ "kind": "link", "sync": { "fields": ["monitorSteps"] } });
        let change = json!({
            "monitorTemplateId": template, "allLinkedToTemplate": true, "settings": sync,
        });
        let change = api.changed(change).await?;
        assert_eq!(change["progress"]["changed"], 2, "{change}");
        assert_eq!(api.get(&differing).await?["criteria"]["count"], 0);
        network.poll(&devices, DOWN).await?;
        for monitor in &monitors {
            assert_eq!(network.incidents_of(*monitor).await?, ["Down"]);
        }
        Ok(())
    })
}

/// Issue #20534: an empty probe agreement asks for all probes, and a template may have no labels.
/// Whatever brings them to a monitor brings that too, to one or to many, and counts them as synced.
/// Without an interval in the template a monitor keeps its own.
#[test]
fn what_a_template_leaves_empty_reaches_its_monitors() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(api) = Api::open().await? else {
            return Ok(());
        };
        let network = &api.network;
        let first = api.template_with_everything("First").await?;
        let empty = api.template("Empty", json!({})).await?;
        let own = json!({
            "minimumProbeAgreement": 1, "monitoringInterval": "*/10 * * * *",
            "labels": [api.label("Payments").await?],
        });
        let mut monitors = Vec::new();
        for address in ["10.62.0.1", "10.62.0.2", "10.62.0.3"] {
            let device = network.device(address, json!({})).await?;
            let steps = network
                .device_steps(Some(device), "First", is_down())
                .await?;
            let monitor = json!({
                "name": address, "monitorType": "Network Device", "monitorSteps": steps,
                "monitorTemplateId": first,
            });
            let monitor = network.create("Monitor", with(monitor, own.clone()));
            monitors.push(monitor.await?);
        }
        let mut of_empty = runs(Some(empty), "Empty", Some(("*/10 * * * *", 1)));
        of_empty.3 = None;

        // Linked, alone and with others, a monitor keeps its labels.
        let link = format!("/monitor-template/{empty}/link-monitor/{}", monitors[0]);
        api.post(&link, json!({ "applyTemplateSettings": true }))
            .await?;
        let others = json!({ "monitorIds": &monitors[1..] });
        let change = api.moved_to(empty, others).await?;
        assert_eq!(change["progress"]["changed"], 2, "{change}");
        let own_labels = json!(["Payments"]);
        for monitor in &monitors {
            assert_eq!(api.runs(*monitor).await?, of_empty);
            assert_eq!(api.own(*monitor).await?["labels"], own_labels);
        }

        network.update("Monitor", &monitors, own.clone()).await?;
        let sync = format!("/monitor-template/{empty}/sync-to-linked-monitors");
        let synced_all = json!({ "totalLinkedMonitors": 3, "syncedMonitors": 3 });
        for (fields, labels) in [
            (
                json!(["monitoringInterval", "minimumProbeAgreement"]),
                own_labels,
            ),
            (json!(["labels"]), json!([])),
        ] {
            let synced = api.post(&sync, json!({ "fields": fields })).await?;
            assert_eq!(synced, synced_all, "{fields}");
            for monitor in &monitors {
                assert_eq!(api.runs(*monitor).await?, of_empty, "{fields}");
                assert_eq!(api.own(*monitor).await?["labels"], labels, "{fields}");
            }
        }

        network.update("Monitor", &monitors[..1], own).await?;
        let sync = format!("/monitor-template/{empty}/sync-to-monitor/{}", monitors[0]);
        api.post(&sync, json!({})).await?;
        assert_eq!(api.runs(monitors[0]).await?, of_empty);
        assert_eq!(api.own(monitors[0]).await?["labels"], json!([]));
        Ok(())
    })
}

/// Issues #17362 and #17366: a network alert policy that gets another template moves its monitors
/// there. They stay its own and keep what is theirs. One that a person unlinked or linked to
/// another template is that person's: the policy neither changes, pauses nor deletes it, and gives
/// its device no other.
#[test]
fn a_policy_moves_its_monitors_and_leaves_alone_what_a_person_took_over() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(api) = Api::open().await? else {
            return Ok(());
        };
        let network = &api.network;
        let first = api.template("First", json!({})).await?;
        let second = api.template_with_everything("Second").await?;
        let own = api.template("Own", json!({})).await?;
        let site = network.site("Berlin", json!({})).await?;
        let mut devices = Vec::new();
        for address in ["10.61.0.1", "10.61.0.2", "10.61.0.3", "10.61.0.4"] {
            let device = network.device(address, json!({ "siteId": site }));
            devices.push(device.await?);
        }
        let scope = json!({ "siteIds": [site] });
        let policy = json!({ "name": "Shops", "monitorTemplateId": first, "scope": scope });
        let policy = network.create("NetworkAlertPolicy", policy).await?;
        network.settled().await?;
        let mut monitors = Vec::new();
        for device in &devices {
            monitors.push(api.monitor_of(*device).await?);
        }
        let typed = json!({
            "description": "The till", "labels": [api.label("Payments").await?],
            "customFields": { "Vendor": "Dell", "Rack": "R4 / U12" },
        });
        network.update("Monitor", &monitors, typed).await?;

        let (moved, taken) = monitors.split_at(2);
        let unlink = format!("/monitor-template/{first}/unlink-monitor/{}", taken[0]);
        api.post(&unlink, json!({})).await?;
        let link = format!("/monitor-template/{own}/link-monitor/{}", taken[1]);
        api.post(&link, json!({ "applyTemplateSettings": true }))
            .await?;
        for monitor in taken {
            let belongs_to: (Option<Uuid>, Option<Uuid>, Option<Uuid>) = sqlx::query_as(
                r#"SELECT "networkAlertPolicyId", "releasedFromNetworkAlertPolicyId",
                          "createdFromMonitorTemplateId"
                   FROM "Monitor" WHERE "_id" = $1"#,
            )
            .bind(monitor)
            .fetch_one(network.pool())
            .await?;
            assert_eq!(belongs_to, (None, Some(policy), Some(first)));
        }

        network.poll(&devices, DOWN).await?;
        let before = [api.own(moved[0]).await?, api.own(moved[1]).await?];
        let to_second = json!({ "monitorTemplateId": second });
        network
            .update("NetworkAlertPolicy", &[policy], to_second)
            .await?;
        network.settled().await?;
        let change = network.first("MonitorTemplateChange", "TRUE").await?;
        let change = api.change(&change.to_string()).await?;
        assert_eq!(change["networkAlertPolicyId"], json!(policy), "{change}");
        assert_eq!(change["networkAlertPolicyName"], "Shops");
        let counted = ["total", "changed", "resolvedIncidents"].map(|of| &change["progress"][of]);
        assert_eq!(counted, [2, 2, 2], "{change}");
        assert!(api.is_synced(policy).await?);

        network.poll(&devices, DOWN).await?;
        let of_second = runs(Some(second), "Second", Some(("*/10 * * * *", 1)));
        for (monitor, own) in moved.iter().zip(before) {
            assert_eq!(api.own(*monitor).await?, own);
            assert_eq!(api.runs(*monitor).await?, of_second);
            assert_eq!(network.incidents_of(*monitor).await?, ["First", "Second"]);
        }
        for (monitor, template, criterion) in
            [(taken[0], None, "First"), (taken[1], Some(own), "Own")]
        {
            assert_eq!(api.runs(monitor).await?, runs(template, criterion, None));
            assert_eq!(network.incidents_of(monitor).await?, [criterion]);
        }

        for (is_enabled, paused) in [(false, [true, true, false, false]), (true, [false; 4])] {
            let switch = json!({ "isEnabled": is_enabled });
            network
                .update("NetworkAlertPolicy", &[policy], switch)
                .await?;
            network.settled().await?;
            assert_eq!(api.paused(&monitors).await?, paused);
        }
        for (device, monitor) in devices.iter().zip(&monitors) {
            assert_eq!(api.monitor_of(*device).await?, *monitor);
        }
        network.delete("NetworkAlertPolicy", policy).await?;
        assert_eq!(api.paused(moved).await?, Vec::<bool>::new());
        assert_eq!(api.paused(taken).await?, [false, false]);
        Ok(())
    })
}

/// Issue #17362: a move that was cut short is shown with the policies and finished by the sweep.
/// One on its way to a template that the policy no longer names goes no further, and a monitor that
/// a person unlinks meanwhile stays as it is. The policy says that its monitors run its template
/// after a move, and after a sync of the template.
#[test]
fn a_move_that_was_cut_short_is_finished_by_the_sweep() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(api) = Api::open().await? else {
            return Ok(());
        };
        let network = &api.network;
        let mut templates = Vec::new();
        for name in ["First", "Second", "Third"] {
            templates.push(api.template(name, json!({})).await?);
        }
        let site = network.site("Berlin", json!({})).await?;
        let mut devices = Vec::new();
        for address in ["10.62.0.1", "10.62.0.2"] {
            let device = network.device(address, json!({ "siteId": site }));
            devices.push(device.await?);
        }
        let scope = json!({ "siteIds": [site] });
        let policy = json!({ "name": "Shops", "monitorTemplateId": templates[0], "scope": scope });
        let policy = network.create("NetworkAlertPolicy", policy).await?;
        network.settled().await?;
        let point_at = |template: Uuid| async move {
            let data = json!({ "monitorTemplateId": template });
            network
                .update("NetworkAlertPolicy", &[policy], data)
                .await?;
            network.settled().await
        };
        point_at(templates[1]).await?;
        let change = network.first("MonitorTemplateChange", "TRUE").await?;
        let change = change.to_string();

        let left = api.cut_short(&change, templates[0]).await?;
        api.not_synced(policy).await?;
        let shown = api.get("/monitor-template-change/project/active").await?;
        let shown = &shown["changes"][0];
        assert_eq!(shown["networkAlertPolicyName"], "Shops", "{shown}");
        assert_eq!(shown["progress"]["processed"], 1, "{shown}");
        api.sweep(&change).await?;
        let finished = api.change(&change).await?;
        assert_eq!(finished["status"], "Completed", "{finished}");
        assert_eq!(finished["progress"]["changed"], 2, "{finished}");
        assert_eq!(api.runs(left).await?.0, Some(templates[1]));
        assert!(api.is_synced(policy).await?);

        let left = api.cut_short(&change, templates[0]).await?;
        point_at(templates[2]).await?;
        api.sweep(&change).await?;
        let stopped = api.change(&change).await?;
        assert_eq!(stopped["status"], "Stopped", "{stopped}");
        assert_eq!(stopped["lines"][0]["monitorId"], json!(left), "{stopped}");
        assert_eq!(stopped["lines"][0]["reason"], "The change was stopped.");
        for device in devices {
            let monitor = api.monitor_of(device).await?;
            let of_third = runs(Some(templates[2]), "Third", None);
            assert_eq!(api.runs(monitor).await?, of_third);
        }
        assert!(api.is_synced(policy).await?);

        api.not_synced(policy).await?;
        let sync = format!("/monitor-template/{}/sync-to-linked-monitors", templates[2]);
        api.post(&sync, json!({})).await?;
        assert!(api.is_synced(policy).await?);

        let to_third = format!(r#""monitorTemplateId" = '{}'"#, templates[2]);
        let change = network.first("MonitorTemplateChange", &to_third).await?;
        let change = change.to_string();
        let left = api.cut_short(&change, templates[0]).await?;
        let unlink = format!("/monitor-template/{}/unlink-monitor/{left}", templates[0]);
        api.post(&unlink, json!({})).await?;
        api.sweep(&change).await?;
        let skipped = &api.change(&change).await?["lines"][0];
        assert_eq!(skipped["monitorId"], json!(left), "{skipped}");
        assert_eq!(skipped["outcome"], "skipped", "{skipped}");
        assert_eq!(api.runs(left).await?.0, None);
        Ok(())
    })
}
