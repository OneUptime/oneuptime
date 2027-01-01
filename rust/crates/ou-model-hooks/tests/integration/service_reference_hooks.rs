//! The references each Node service checks itself (`getRelationsCheckedByService`,
//! `getListsCheckedByService`), which `ou-model-hooks` declares and checks under the tables of
//! those services, run by `PgService` over a real PostgreSQL holding the Node release's schema
//! (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).

use async_trait::async_trait;
use ou_db_pg::record_privacy::{private_parent_write_reason, PRIVATE_WRITE_REASON};
use ou_db_pg::{
    CreateBy, DbError, HookContext, InteractionProps, ListChange, ModelHooks, OnCreate,
    PgHookRegistry, PgRow, PgService, PgServiceConfig, PlanType, RbacEngine, SqlxPgExecutor,
    UpdateBy, UserPermission, UserTenantAccessPermission,
};
use ou_model_hooks::service_references::{
    check_create_for_table, has_takeover, PACKET_CAPTURE_GLOBAL_PROBE_MESSAGE,
    PACKET_CAPTURE_PROBE_NOT_FOUND_MESSAGE, PROBE_NOT_ATTACHABLE_MESSAGE,
    PROBE_OF_ANOTHER_PROJECT_MESSAGE,
};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const OTHER_PROJECT: &str = "22222222-2222-4222-8222-222222222222";
const OWNER: &str = "33333333-3333-4333-8333-333333333333";
const STRANGER: &str = "44444444-4444-4444-8444-444444444444";
const TEAM: &str = "55555555-5555-4555-8555-555555555555";
const MISSING: &str = "77777777-7777-4777-8777-777777777777";
const ALSO_MISSING: &str = "88888888-8888-4888-8888-888888888888";

const GLOBAL_PROBE: &str = "a1a1a1a1-0000-4000-8000-000000000001";
const OUR_PROBE: &str = "a1a1a1a1-0000-4000-8000-000000000002";
const THEIR_PROBE: &str = "a1a1a1a1-0000-4000-8000-000000000003";
/// Probes of a project that are marked as global ones, as no release makes them.
const OUR_MARKED_PROBE: &str = "a1a1a1a1-0000-4000-8000-000000000004";
const THEIR_MARKED_PROBE: &str = "a1a1a1a1-0000-4000-8000-000000000005";
const MONITOR_STATUS: &str = "b2b2b2b2-0000-4000-8000-000000000001";
const MONITOR: &str = "b2b2b2b2-0000-4000-8000-000000000002";
const LABEL: &str = "c3c3c3c3-0000-4000-8000-000000000001";
const THEIR_LABEL: &str = "c3c3c3c3-0000-4000-8000-000000000002";
const SECRET: &str = "c3c3c3c3-0000-4000-8000-000000000003";
const OTHER_SECRET: &str = "c3c3c3c3-0000-4000-8000-000000000004";
const SITE: &str = "d4d4d4d4-0000-4000-8000-000000000001";
const THEIR_SITE: &str = "d4d4d4d4-0000-4000-8000-000000000002";
const PAGE: &str = "e5e5e5e5-0000-4000-8000-000000000001";
const OTHER_PAGE: &str = "e5e5e5e5-0000-4000-8000-000000000002";
const OTHER_PAGE_GROUP: &str = "e5e5e5e5-0000-4000-8000-000000000003";
const PAGE_GROUP: &str = "e5e5e5e5-0000-4000-8000-000000000004";

const ALERT_SEVERITY: &str = "f6f6f6f6-0000-4000-8000-000000000001";
const INCIDENT_SEVERITY: &str = "f6f6f6f6-0000-4000-8000-000000000002";
const ALERT_STATE: &str = "f6f6f6f6-0000-4000-8000-000000000003";
const INCIDENT_STATE: &str = "f6f6f6f6-0000-4000-8000-000000000004";
const ALERT: &str = "f6f6f6f6-0000-4000-8000-000000000005";
const ALERT_EPISODE: &str = "f6f6f6f6-0000-4000-8000-000000000006";
const INCIDENT: &str = "f6f6f6f6-0000-4000-8000-000000000007";
const SLO: &str = "f6f6f6f6-0000-4000-8000-000000000008";
const MONITOR_TEMPLATE: &str = "f6f6f6f6-0000-4000-8000-000000000009";
const OID_TEMPLATE: &str = "f6f6f6f6-0000-4000-8000-00000000000a";
const DEVICE: &str = "f6f6f6f6-0000-4000-8000-00000000000b";
const DATABASE: &str = "f6f6f6f6-0000-4000-8000-00000000000c";
const RUNNER: &str = "f6f6f6f6-0000-4000-8000-00000000000d";
const CLUSTER: &str = "f6f6f6f6-0000-4000-8000-00000000000e";
const HOST: &str = "f6f6f6f6-0000-4000-8000-00000000000f";
const BURN_RATE_RULE: &str = "f6f6f6f6-0000-4000-8000-000000000010";
const STATUS_RULE: &str = "f6f6f6f6-0000-4000-8000-000000000011";
const COMPLIANCE: &str = "f6f6f6f6-0000-4000-8000-000000000012";
const SSO: &str = "f6f6f6f6-0000-4000-8000-000000000013";
const IMPORT_RULE: &str = "f6f6f6f6-0000-4000-8000-000000000014";
const SITE_RULE: &str = "f6f6f6f6-0000-4000-8000-000000000015";
const PRIVATE_ALERT: &str = "f6f6f6f6-0000-4000-8000-000000000016";
const PRIVATE_ALERT_EPISODE: &str = "f6f6f6f6-0000-4000-8000-000000000017";
const PRIVATE_INCIDENT_EPISODE: &str = "f6f6f6f6-0000-4000-8000-000000000018";
const MEMBER: &str = "99999999-9999-4999-8999-999999999999";
const OTHER_TEAM: &str = "66666666-6666-4666-8666-666666666666";

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

fn project_owner() -> InteractionProps {
    let mut props = InteractionProps::for_user(OWNER, Some(PROJECT));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// `ProjectScopedReferenceValidator`'s refusal of one record.
fn not_in_project(subject: &str, model: &str, id: &str) -> Result<(), DbError> {
    Err(DbError::BadData(format!(
        "This {subject} references records that are not in this project: {model} \"{id}\". Please pick values from this project and try again."
    )))
}

fn refused(message: &str) -> Result<(), DbError> {
    Err(DbError::BadData(message.to_string()))
}

/// A service with this crate's hooks over `pool`, on an install that bills its projects or not.
fn service(pool: &PgPool, is_billing_enabled: bool) -> Result<PgService, HookError> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks, &ModelHookDeps::default())?;
    let config = PgServiceConfig {
        hooks,
        rbac: RbacEngine::new().with_billing_enabled(is_billing_enabled),
        ..PgServiceConfig::default()
    };
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        config,
    ))
}

type HookError = Box<dyn std::error::Error>;

/// What the hooks of `table_name` say to a create of `data` by `props`, before it is written.
async fn create_check(
    service: &PgService,
    table_name: &str,
    data: Value,
    props: &InteractionProps,
) -> Result<Result<(), DbError>, HookError> {
    let table = table(table_name)?;
    let hooks = service.hooks().get(table_name).ok_or(table_name)?.clone();
    let ctx = HookContext { service, table };
    let create_by = CreateBy::new(row(data), props.clone());
    Ok(hooks.on_before_create(ctx, create_by).await.map(|_| ()))
}

/// What the hooks of `table_name` say to `update_by`, before it is written.
/// Entry-by-entry list changes are expanded by `PgService::update_by` before hooks run, so
/// those updates go through the service itself.
async fn update_check(
    service: &PgService,
    table_name: &str,
    update_by: UpdateBy,
) -> Result<Result<(), DbError>, HookError> {
    let table = table(table_name)?;
    if update_by.list_changes.is_some() {
        return Ok(service.update_by(table, update_by).await.map(|_| ()));
    }
    let hooks = service.hooks().get(table_name).ok_or(table_name)?.clone();
    let ctx = HookContext { service, table };
    Ok(hooks.on_before_update(ctx, update_by).await.map(|_| ()))
}

/// A burn rate rule that says when it raises an alert, with `more`.
fn burn_rate_rule(more: Value) -> Value {
    let mut rule = row(more);
    rule.extend(row(json!({
        "burnRateThreshold": 14.4, "longWindowInMinutes": 60, "shortWindowInMinutes": 5
    })));
    Value::Object(rule)
}

async fn seed(pool: &PgPool, statements: &[String]) -> TestResult {
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(pool)
            .await?;
    }
    Ok(())
}

fn projects_and_people() -> Vec<String> {
    vec![
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{OTHER_PROJECT}', 1, 'Globex', 'globex')"),
        format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{OWNER}', 1, 'owner@example.com', 'owner')"),
        format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{STRANGER}', 1, 'stranger@example.com', 'stranger')"),
        format!("INSERT INTO \"Team\" (_id, version, \"projectId\", name, slug) VALUES ('{TEAM}', 1, '{PROJECT}', 'SRE', 'sre')"),
        format!("INSERT INTO \"TeamMember\" (_id, version, \"projectId\", \"teamId\", \"userId\") VALUES ('{}', 1, '{PROJECT}', '{TEAM}', '{OWNER}')", Uuid::new_v4()),
    ]
}

fn probes() -> Vec<String> {
    [
        (GLOBAL_PROBE, None, true),
        (OUR_PROBE, Some(PROJECT), false),
        (THEIR_PROBE, Some(OTHER_PROJECT), false),
        (OUR_MARKED_PROBE, Some(PROJECT), true),
        (THEIR_MARKED_PROBE, Some(OTHER_PROJECT), true),
    ]
    .iter()
    .enumerate()
    .map(|(index, (id, project, is_global))| {
        let project = project.map_or("NULL".to_string(), |project| format!("'{project}'"));
        format!(
            "INSERT INTO \"Probe\" (_id, version, key, name, \"probeVersion\", slug, \"projectId\", \"isGlobalProbe\") VALUES ('{id}', 1, 'k{index}', 'Probe {index}', '1.0.0', 'probe-{index}', {project}, {is_global})"
        )
    })
    .collect()
}

/// The records of the project a write may name, and the rules and connections an update writes.
fn project_records() -> Vec<String> {
    let insert = |table: &str, columns: &str, values: &str| {
        format!(
            "INSERT INTO \"{table}\" (_id, version, \"projectId\", {columns}) VALUES ({values})"
        )
    };
    let record = |id: &str, rest: &str| format!("'{id}', 1, '{PROJECT}', {rest}");
    vec![
        insert("AlertSeverity", "name, slug, color, \"order\"", &record(ALERT_SEVERITY, "'High', 'high', '#ff0000', 1")),
        insert("IncidentSeverity", "name, slug, color, \"order\"", &record(INCIDENT_SEVERITY, "'High', 'high', '#ff0000', 1")),
        insert("AlertState", "name, color, \"order\"", &record(ALERT_STATE, "'Created', '#ff0000', 1")),
        insert("IncidentState", "name, slug, color, \"order\"", &record(INCIDENT_STATE, "'Created', 'created', '#ff0000', 1")),
        insert("Alert", "title, \"alertSeverityId\", \"currentAlertStateId\"", &record(ALERT, &format!("'Disk', '{ALERT_SEVERITY}', '{ALERT_STATE}'"))),
        insert("AlertEpisode", "title, \"currentAlertStateId\"", &record(ALERT_EPISODE, &format!("'Disks', '{ALERT_STATE}'"))),
        insert("Incident", "title, slug, \"incidentSeverityId\", \"currentIncidentStateId\"", &record(INCIDENT, &format!("'Outage', 'outage', '{INCIDENT_SEVERITY}', '{INCIDENT_STATE}'"))),
        insert("ServiceLevelObjective", "name, slug, \"targetPercentage\"", &record(SLO, "'API', 'api', 99.9")),
        insert("MonitorStatus", "name, slug, color, priority, \"isOperationalState\"", &record(MONITOR_STATUS, "'Operational', 'operational', '#00ff00', 1, TRUE")),
        insert("Monitor", "name, slug, \"monitorType\", \"currentMonitorStatusId\"", &record(MONITOR, &format!("'API', 'api', 'Manual', '{MONITOR_STATUS}'"))),
        insert("MonitorTemplate", "\"templateName\", slug, \"monitorType\"", &record(MONITOR_TEMPLATE, "'Manual', 'manual', 'Manual'")),
        insert("NetworkDeviceOidTemplate", "name, slug", &record(OID_TEMPLATE, "'Cisco', 'cisco'")),
        insert("NetworkSite", "name, slug", &record(SITE, "'HQ', 'hq'")),
        insert("NetworkDevice", "name, slug, hostname", &record(DEVICE, "'Core', 'core', 'core.example.com'")),
        insert("DatabaseServer", "name, slug, \"databaseIdentifier\", \"dbSystem\"", &record(DATABASE, "'Orders', 'orders', 'orders', 'postgresql'")),
        // The one the Kubernetes agent chart installed in the cluster: no other may be bound to it.
        insert("Runner", "name, slug, key", &record(RUNNER, "'kubernetes-agent/prod', 'runner', 'runner-key'")),
        insert("KubernetesCluster", "name, slug, \"clusterIdentifier\"", &record(CLUSTER, "'Prod', 'prod', 'prod'")),
        insert("Host", "name, slug, \"hostIdentifier\"", &record(HOST, "'web-1', 'web-1', 'web-1'")),
        insert("Label", "name, slug, color", &record(LABEL, "'Prod', 'prod', '#000000'")),
        insert("StatusPage", "name, slug", &record(PAGE, "'Public', 'public'")),
        insert("StatusPage", "name, slug", &record(OTHER_PAGE, "'Internal', 'internal'")),
        insert("StatusPageGroup", "\"statusPageId\", name, slug, \"order\"", &record(OTHER_PAGE_GROUP, &format!("'{OTHER_PAGE}', 'APIs', 'apis', 1"))),
        insert("StatusPageGroup", "\"statusPageId\", name, slug, \"order\"", &record(PAGE_GROUP, &format!("'{PAGE}', 'Web', 'web', 1"))),
        insert("ServiceLevelObjectiveBurnRateRule", "name, \"serviceLevelObjectiveId\", \"burnRateThreshold\", \"longWindowInMinutes\", \"shortWindowInMinutes\"", &record(BURN_RATE_RULE, &format!("'Fast burn', '{SLO}', 14.4, 60, 5"))),
        format!("INSERT INTO \"ServiceLevelObjectiveBurnRateRuleAlertLabel\" (\"serviceLevelObjectiveBurnRateRuleId\", \"labelId\") VALUES ('{BURN_RATE_RULE}', '{LABEL}')"),
        insert("StatusPageMonitorRule", "name, \"statusPageId\"", &record(STATUS_RULE, &format!("'APIs', '{PAGE}'"))),
        insert("TeamComplianceSetting", "\"teamId\", \"ruleType\"", &record(COMPLIANCE, &format!("'{TEAM}', 'HasNotificationEmailMethod'"))),
        insert("ProjectSSO", "name, description, \"signOnURL\", \"issuerURL\", \"publicCertificate\", \"digestMethod\", \"signatureMethod\"", &record(SSO, "'Okta', 'Okta', 'https://sso.example.com', 'https://sso.example.com', 'certificate', 'SHA256', 'RSA-SHA256'")),
        insert("NetworkDeviceAutoImportRule", "name", &record(IMPORT_RULE, "'Switches'")),
        insert("NetworkSiteAssignmentRule", "\"siteId\"", &record(SITE_RULE, &format!("'{SITE}'"))),
    ]
}

#[tokio::test]
async fn each_service_refuses_what_it_takes_over_in_its_own_words() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool, &projects_and_people()).await?;
    let service = service(&pool, false)?;
    let owner = project_owner();
    let root = InteractionProps::root();
    let probe_not_found = "Probe not found. Pick one of this project's probes.";
    let slos = |subject: &str| {
        refused(&format!(
            "This {subject} references Service Level Objectives that do not exist in this project: \"{MISSING}\". Please pick SLOs from this project and try again."
        ))
    };
    let cases: Vec<(&str, Value, &InteractionProps, Result<(), DbError>)> = vec![
        ("Alert", json!({ "alertSeverityId": MISSING }), &owner, not_in_project("alert", "Alert Severity", MISSING)),
        (
            "Alert",
            json!({ "alertSeverityId": MISSING, "alertSeverity": { "_id": ALSO_MISSING } }),
            &owner,
            refused("Conflicting Alert Severity references were provided. alertSeverityId and alertSeverity are names for the same field and must hold the same value: send only one of them, or the same id in each."),
        ),
        ("Alert", json!({ "serviceLevelObjectives": [{ "_id": MISSING }] }), &owner, slos("alert")),
        ("AlertEpisode", json!({ "alertSeverityId": MISSING }), &owner, not_in_project("alert episode", "Alert Severity", MISSING)),
        (
            "AlertEpisodeMember",
            json!({ "alertEpisodeId": MISSING, "alertId": ALSO_MISSING }),
            &owner,
            refused("The episode to add the alert to does not exist in this project, or you do not have access to it."),
        ),
        ("AlertEpisodeMember", json!({ "alertEpisodeId": MISSING, "projectId": PROJECT }), &root, Ok(())),
        (
            "DatabaseServerEndpoint",
            json!({ "databaseServerId": MISSING }),
            &owner,
            Err(DbError::NotAuthorized("Database not found, or you do not have permission to edit it. Adding an endpoint to a database needs permission to edit that database.".to_string())),
        ),
        ("DatabaseServerEndpoint", json!({ "databaseServerId": MISSING, "projectId": PROJECT }), &root, Ok(())),
        ("Host", json!({ "collectionProbeId": MISSING }), &owner, refused("The selected probe does not exist.")),
        ("HostConnectionTest", json!({ "hostId": MISSING }), &owner, refused("The selected host does not exist.")),
        ("Incident", json!({ "labels": [MISSING] }), &owner, not_in_project("incident", "Label", MISSING)),
        ("Incident", json!({ "kubernetesClusters": [MISSING] }), &owner, not_in_project("incident", "Kubernetes Cluster", MISSING)),
        ("Incident", json!({ "serviceLevelObjectives": [MISSING] }), &owner, slos("incident")),
        (
            "IncidentAlert",
            json!({ "incidentId": MISSING }),
            &owner,
            refused("The incident to link does not exist in this project, or you do not have access to it."),
        ),
        ("IncidentAlert", json!({ "alertId": MISSING, "projectId": PROJECT }), &root, not_in_project("incident alert link", "Alert", MISSING)),
        ("IncidentEpisode", json!({ "incidentSeverity": { "_id": MISSING } }), &owner, not_in_project("incident episode", "Incident Severity", MISSING)),
        (
            "IncidentEpisodeMember",
            json!({ "incidentEpisodeId": MISSING }),
            &owner,
            refused("The episode to add the incident to does not exist in this project, or you do not have access to it."),
        ),
        ("IncidentTemplate", json!({ "initialIncidentStateId": MISSING }), &owner, not_in_project("incident template", "Incident State", MISSING)),
        ("KubernetesCluster", json!({ "aiAccessRunnerId": MISSING }), &owner, refused("Runner not found or it does not belong to this project.")),
        (
            "KubernetesCluster",
            json!({ "aiAccessRunnerId": MISSING }),
            &root,
            refused("The project of this Kubernetes cluster could not be resolved, so its AI access Runner cannot be checked."),
        ),
        ("Monitor", json!({ "monitorTemplateId": MISSING, "monitorType": "Manual" }), &owner, refused("Monitor template not found.")),
        (
            "Monitor",
            json!({ "monitorTemplateId": MISSING, "projectId": PROJECT }),
            &root,
            refused("Project ID is required when linking a monitor template."),
        ),
        ("Monitor", json!({ "dependsOnMonitors": [MISSING] }), &owner, not_in_project("monitor", "Monitor", MISSING)),
        ("MonitorProbe", json!({ "probeId": MISSING }), &owner, refused(PROBE_NOT_ATTACHABLE_MESSAGE)),
        ("MonitorSecret", json!({ "monitors": [{ "_id": MISSING }] }), &owner, not_in_project("monitor secret", "Monitor", MISSING)),
        ("NetworkDevice", json!({ "probeId": MISSING }), &owner, refused(PROBE_NOT_ATTACHABLE_MESSAGE)),
        ("NetworkDeviceAutoImportRule", json!({ "oidTemplateId": MISSING }), &owner, refused("OID Collection Template not found.")),
        (
            "NetworkDeviceAutoImportRule",
            json!({ "monitorTemplateId": MISSING, "isExclusion": true }),
            &owner,
            refused("Exclusion rules cannot select a monitor template."),
        ),
        ("NetworkDeviceAutoImportRule", json!({ "monitorTemplateId": MISSING }), &owner, refused("Monitor template not found.")),
        ("NetworkSite", json!({ "probeId": MISSING }), &owner, refused(PROBE_NOT_ATTACHABLE_MESSAGE)),
        ("NetworkSite", json!({ "probe": 7 }), &owner, refused("probe must contain a valid Probe ID.")),
        (
            "NetworkSiteAssignmentRule",
            json!({ "siteId": MISSING }),
            &owner,
            refused("This network site assignment rule's site is not in this project. Please pick a site from this project and try again."),
        ),
        ("OpenStackCloud", json!({ "collectionProbeId": MISSING }), &owner, refused(probe_not_found)),
        ("OpenStackCloudCheck", json!({ "openStackCloudId": MISSING }), &owner, refused("OpenStack cloud not found.")),
        ("OpenStackCloudConnectionTest", json!({ "openStackCloudId": MISSING }), &owner, refused("Cloud not found.")),
        ("PacketCapture", json!({ "probeId": MISSING }), &owner, refused(PACKET_CAPTURE_PROBE_NOT_FOUND_MESSAGE)),
        ("PacketCapture", json!({ "networkDeviceId": MISSING }), &owner, refused("Network Device not found.")),
        ("ProjectOIDC", json!({ "teams": [MISSING] }), &owner, refused("One or more of the teams you picked are not in this project.")),
        ("ProjectSSO", json!({ "teams": [{ "_id": TEAM }, "nope"] }), &owner, refused("Teams must be given by their IDs.")),
        ("ProjectSSO", json!({ "teams": [{ "_id": TEAM }] }), &owner, Ok(())),
        (
            "ProjectSSO",
            json!({ "teams": [TEAM] }),
            &root,
            refused("Teams can only be picked for a provider that belongs to a project."),
        ),
        ("ScheduledMaintenance", json!({ "statusPages": [MISSING] }), &owner, not_in_project("maintenance event", "Status Page", MISSING)),
        (
            "ScheduledMaintenanceTemplate",
            json!({ "changeMonitorStatusToId": MISSING }),
            &owner,
            not_in_project("scheduled maintenance template", "Monitor Status", MISSING),
        ),
        ("ServiceLevelObjectiveBurnRateRule", json!({ "serviceLevelObjectiveId": MISSING }), &owner, slos("SLO burn rate rule")),
        (
            "ServiceLevelObjectiveBurnRateRule",
            json!({ "alertSeverityId": MISSING }),
            &owner,
            not_in_project("SLO burn rate rule", "Alert Severity", MISSING),
        ),
        (
            "ServiceLevelObjectiveErrorBudgetPolicyTier",
            json!({ "incidentLabels": [MISSING] }),
            &owner,
            not_in_project("SLO error budget policy tier", "Label", MISSING),
        ),
        (
            "ServiceLevelObjectiveErrorBudgetPolicyTier",
            json!({ "incidentOwnerUsers": [{ "_id": OWNER }, { "_id": STRANGER }] }),
            &owner,
            refused(&format!("This SLO error budget policy tier names owner users who are not members of this project: \"{STRANGER}\". Please pick users from this project and try again.")),
        ),
        ("ServiceLevelObjectiveBurnRateRule", burn_rate_rule(json!({ "alertOwnerUsers": [OWNER] })), &owner, Ok(())),
        ("ServiceLevelObjectiveMonitorRule", json!({ "serviceLevelObjective": { "_id": MISSING } }), &owner, slos("SLO monitor rule")),
        (
            "StatusPageMonitorGroupRule",
            json!({ "statusPageId": MISSING }),
            &owner,
            not_in_project("status page monitor group rule", "Status Page", MISSING),
        ),
        (
            "StatusPageMonitorRule",
            json!({ "statusPageId": MISSING, "statusPageGroupId": ALSO_MISSING }),
            &owner,
            refused(&format!("This status page monitor rule references records that are not in this project: Status Page \"{MISSING}\", Status Page Group \"{ALSO_MISSING}\". Please pick values from this project and try again.")),
        ),
        ("StorageArrayConnection", json!({ "collectionProbeId": MISSING }), &owner, refused(probe_not_found)),
        ("StorageArrayConnectionTest", json!({ "storageArrayConnectionId": MISSING }), &owner, refused("Connection not found.")),
        (
            "TeamComplianceSetting",
            json!({ "alertSeverities": [MISSING] }),
            &owner,
            refused("One or more of the selected alert severities do not exist in this project."),
        ),
        (
            "TeamComplianceSetting",
            json!({ "incidentSeverities": ["nope"] }),
            &owner,
            refused("Invalid ID format: \"nope\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\")."),
        ),
        ("TeamMember", json!({ "userId": STRANGER, "teamId": TEAM }), &owner, Ok(())),
        (
            "TelemetryIngestionTeamLabelBudget",
            json!({ "teamId": MISSING }),
            &owner,
            refused("That team is not in this project. Choose one of the project's teams."),
        ),
        (
            "TelemetryIngestionTeamLabelBudget",
            json!({ "label": { "_id": MISSING } }),
            &owner,
            refused("That label is not in this project. Choose one of the project's labels."),
        ),
        ("TelemetryIngestionTeamLabelBudget", json!({ "teamId": TEAM }), &owner, Ok(())),
        (
            "VMwareHealthRuleOverride",
            json!({ "vmwareVCenterId": MISSING }),
            &owner,
            refused("That vCenter is not in this project, or you may not read it. Choose one of the project's vCenters."),
        ),
        ("VMwareVCenter", json!({ "collectionProbeId": MISSING }), &owner, refused(probe_not_found)),
        ("VMwareVCenterConnectionTest", json!({ "vmwareVCenterId": MISSING }), &owner, refused("vCenter not found.")),
        ("XcpNgConnection", json!({ "collectionProbeId": MISSING }), &owner, refused(probe_not_found)),
        ("XcpNgConnectionTest", json!({ "xcpNgConnectionId": MISSING }), &owner, refused("XCP-ng connection not found.")),
    ];
    for (table_name, data, props, expected) in cases {
        let said = create_check(&service, table_name, data.clone(), props).await?;
        assert_eq!(said, expected, "{table_name} {data}");
    }
    Ok(())
}

#[tokio::test]
async fn a_probe_is_held_to_the_rule_of_the_service_that_uses_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool, &projects_and_people()).await?;
    seed(&pool, &probes()).await?;
    let self_hosted = service(&pool, false)?;
    let hosted = service(&pool, true)?;
    let owner = project_owner();

    // A monitor, a device and a site take a global probe or their own. One that has a project is
    // that project's alone, whatever it is marked as.
    for table_name in ["MonitorProbe", "NetworkDevice", "NetworkSite"] {
        for probe in [GLOBAL_PROBE, OUR_PROBE, OUR_MARKED_PROBE] {
            let said =
                create_check(&hosted, table_name, json!({ "probeId": probe }), &owner).await?;
            assert_eq!(said, Ok(()), "{table_name} {probe}");
        }
        for probe in [THEIR_PROBE, THEIR_MARKED_PROBE] {
            let named = json!({ "probe": { "_id": probe } });
            let said = create_check(&hosted, table_name, named, &owner).await?;
            assert_eq!(
                said,
                refused(PROBE_NOT_ATTACHABLE_MESSAGE),
                "{table_name} {probe}"
            );
        }
    }

    // A collector takes its own probe, or, on a self-hosted install, one of the instance's.
    let shared = [
        ("Host", "collectionProbeId", "Pick a custom probe of your own. Shared OneUptime Cloud probes never receive host credentials \u{2014} add a custom probe in your network and select it here."),
        ("HostConnectionTest", "probeId", "Pick a custom probe of your own. Shared OneUptime Cloud probes never receive host credentials \u{2014} add a custom probe in your network and select it here."),
        ("OpenStackCloud", "collectionProbeId", "Pick a probe of your own. Shared probes never receive OpenStack credentials: add a probe in the cloud's network and pick it here."),
        ("OpenStackCloudCheck", "probeId", "Pick a probe of your own. Shared probes never receive OpenStack credentials: add a probe in the cloud's network and pick it here."),
        ("OpenStackCloudConnectionTest", "probeId", "Pick a probe of your own. Shared probes never receive OpenStack credentials: add a probe in the cloud's network and pick it here."),
        ("StorageArrayConnection", "collectionProbeId", "Pick a probe of your own. Shared probes never receive storage passwords - add a probe in the storage network and pick it here."),
        ("StorageArrayConnectionTest", "probeId", "Pick a probe of your own. Shared probes never receive storage passwords - add a probe in the storage network and pick it here."),
        ("VMwareVCenter", "collectionProbeId", "Pick a probe of your own. Shared probes never receive vCenter passwords - add a probe in vCenter's network and pick it here."),
        ("VMwareVCenterConnectionTest", "probeId", "Pick a probe of your own. Shared probes never receive vCenter passwords - add a probe in vCenter's network and pick it here."),
        ("XcpNgConnection", "collectionProbeId", "Pick a probe of your own. Shared probes never receive XCP-ng secrets - add a probe in the network of your Xen Orchestra or pool and pick it here."),
        ("XcpNgConnectionTest", "probeId", "Pick a probe of your own. Shared probes never receive XCP-ng secrets - add a probe in the network of your Xen Orchestra or pool and pick it here."),
    ];
    for (table_name, key, refusal) in shared {
        let global = json!({ key: GLOBAL_PROBE });
        let said = create_check(&self_hosted, table_name, global.clone(), &owner).await?;
        assert_eq!(said, Ok(()), "{table_name}");
        let said = create_check(&hosted, table_name, global, &owner).await?;
        assert_eq!(said, refused(refusal), "{table_name}");
        for probe in [OUR_PROBE, OUR_MARKED_PROBE] {
            let said = create_check(&hosted, table_name, json!({ key: probe }), &owner).await?;
            assert_eq!(said, Ok(()), "{table_name} {probe}");
        }
        for probe in [THEIR_PROBE, THEIR_MARKED_PROBE] {
            let said =
                create_check(&self_hosted, table_name, json!({ key: probe }), &owner).await?;
            assert_eq!(
                said,
                refused(PROBE_OF_ANOTHER_PROJECT_MESSAGE),
                "{table_name} {probe}"
            );
        }
    }

    // A packet capture runs on the project's own probes only.
    let not_found = || refused(PACKET_CAPTURE_PROBE_NOT_FOUND_MESSAGE);
    for (probe, expected) in [
        (GLOBAL_PROBE, refused(PACKET_CAPTURE_GLOBAL_PROBE_MESSAGE)),
        (THEIR_PROBE, not_found()),
        (THEIR_MARKED_PROBE, not_found()),
        (OUR_PROBE, Ok(())),
        (OUR_MARKED_PROBE, Ok(())),
    ] {
        let capture = json!({ "probeId": probe });
        let said = create_check(&self_hosted, "PacketCapture", capture, &owner).await?;
        assert_eq!(said, expected, "{probe}");
    }

    // Through the whole create: a monitor takes a global probe, and another project's is refused
    // in the service's words.
    seed(
        &pool,
        &[
            format!("INSERT INTO \"MonitorStatus\" (_id, version, \"projectId\", name, slug, color, priority) VALUES ('{MONITOR_STATUS}', 1, '{PROJECT}', 'Operational', 'operational', '#00ff00', 1)"),
            format!("INSERT INTO \"Monitor\" (_id, version, \"projectId\", name, slug, \"monitorType\", \"currentMonitorStatusId\") VALUES ('{MONITOR}', 1, '{PROJECT}', 'API', 'api', 'API', '{MONITOR_STATUS}')"),
        ],
    )
    .await?;
    let monitor_probes = table("MonitorProbe")?;
    let attach =
        |probe: &str| row(json!({ "projectId": PROJECT, "monitorId": MONITOR, "probeId": probe }));
    let created = self_hosted
        .create(monitor_probes, attach(GLOBAL_PROBE), &owner, vec![])
        .await?;
    assert_eq!(created.record.get("probeId"), Some(&json!(GLOBAL_PROBE)));
    for probe in [THEIR_PROBE, THEIR_MARKED_PROBE] {
        let refusal = self_hosted
            .create(monitor_probes, attach(probe), &owner, vec![])
            .await
            .err();
        assert_eq!(
            refusal,
            Some(DbError::BadData(PROBE_NOT_ATTACHABLE_MESSAGE.to_string())),
            "{probe}"
        );
    }
    Ok(())
}

/// A client that writes its project's ID in capital letters is answered as one that writes it in
/// small ones, in the `tenantid` header and in what it creates (#18926).
#[tokio::test]
async fn a_projects_id_in_capital_letters_is_the_same_project() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool, &projects_and_people()).await?;
    seed(&pool, &probes()).await?;
    let service = service(&pool, true)?;
    let mut owner = project_owner();
    owner.tenant_id = Some(PROJECT.to_uppercase());
    let root = InteractionProps::root();
    for (table_name, key) in [
        ("Host", "collectionProbeId"),
        ("OpenStackCloudConnectionTest", "probeId"),
        ("PacketCapture", "probeId"),
    ] {
        for (props, project) in [(&owner, None), (&root, Some(PROJECT.to_uppercase()))] {
            for (probe, is_taken) in [(OUR_PROBE, true), (THEIR_PROBE, false)] {
                let mut data = json!({ key: probe });
                if let Some(project) = &project {
                    data["projectId"] = json!(project);
                }
                let said = create_check(&service, table_name, data, props).await?;
                assert_eq!(said.is_ok(), is_taken, "{table_name} {probe}: {said:?}");
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_team_member_invites_a_person_not_yet_in_the_project() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool, &projects_and_people()).await?;
    let service = service(&pool, false)?;
    let invitation = row(json!({ "projectId": PROJECT, "teamId": TEAM, "userId": STRANGER }));
    let created = service
        .create(table("TeamMember")?, invitation, &project_owner(), vec![])
        .await?;
    assert_eq!(created.record.get("userId"), Some(&json!(STRANGER)));
    Ok(())
}

#[tokio::test]
async fn an_update_is_checked_in_each_project_it_writes() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool, &projects_and_people()).await?;
    seed(&pool, &probes()).await?;
    seed(
        &pool,
        &[
            format!("INSERT INTO \"Label\" (_id, version, \"projectId\", name, slug, color) VALUES ('{LABEL}', 1, '{PROJECT}', 'Prod', 'prod', '#000000')"),
            format!("INSERT INTO \"Label\" (_id, version, \"projectId\", name, slug, color) VALUES ('{THEIR_LABEL}', 1, '{OTHER_PROJECT}', 'Prod', 'prod', '#000000')"),
            format!("INSERT INTO \"MonitorSecret\" (_id, version, \"projectId\", name) VALUES ('{SECRET}', 1, '{PROJECT}', 'Old')"),
            format!("INSERT INTO \"MonitorSecret\" (_id, version, \"projectId\", name) VALUES ('{OTHER_SECRET}', 1, '{PROJECT}', 'New')"),
            format!("INSERT INTO \"MonitorSecretLabel\" (\"monitorSecretId\", \"labelId\") VALUES ('{SECRET}', '{THEIR_LABEL}')"),
            format!("INSERT INTO \"NetworkSite\" (_id, version, \"projectId\", name, slug) VALUES ('{SITE}', 1, '{PROJECT}', 'HQ', 'hq')"),
            format!("INSERT INTO \"NetworkSite\" (_id, version, \"projectId\", name, slug) VALUES ('{THEIR_SITE}', 1, '{OTHER_PROJECT}', 'HQ', 'their-hq')"),
            format!("INSERT INTO \"StatusPage\" (_id, version, \"projectId\", name, slug) VALUES ('{PAGE}', 1, '{PROJECT}', 'Public', 'public')"),
            format!("INSERT INTO \"StatusPage\" (_id, version, \"projectId\", name, slug) VALUES ('{OTHER_PAGE}', 1, '{PROJECT}', 'Internal', 'internal')"),
            format!("INSERT INTO \"StatusPageGroup\" (_id, version, \"projectId\", \"statusPageId\", name, slug, \"order\") VALUES ('{OTHER_PAGE_GROUP}', 1, '{PROJECT}', '{OTHER_PAGE}', 'APIs', 'apis', 1)"),
        ],
    )
    .await?;
    let service = service(&pool, false)?;
    let owner = project_owner();
    let id = |id: &str| Uuid::parse_str(id);

    // A secret may keep another project's label it holds already, but gains none.
    let labels = json!({ "labels": [{ "_id": LABEL }, { "_id": THEIR_LABEL }] });
    let keeps = UpdateBy::by_id(id(SECRET)?, row(labels.clone()), owner.clone());
    assert_eq!(
        update_check(&service, "MonitorSecret", keeps).await?,
        Ok(())
    );
    let gains = UpdateBy::by_id(id(OTHER_SECRET)?, row(labels), owner.clone());
    assert_eq!(
        update_check(&service, "MonitorSecret", gains).await?,
        not_in_project("monitor secret", "Label", THEIR_LABEL)
    );
    let mut adds = UpdateBy::by_id(id(OTHER_SECRET)?, row(json!({})), owner.clone());
    let change = ListChange {
        add: vec![id(THEIR_LABEL)?],
        remove: vec![],
    };
    adds.list_changes = Some(BTreeMap::from([("labels".to_string(), change)]));
    assert_eq!(
        update_check(&service, "MonitorSecret", adds).await?,
        not_in_project("monitor secret", "Label", THEIR_LABEL)
    );

    // OneUptime's update of sites in two projects holds the probe to each.
    let both_sites = json!({ "_id": { "_type": "Includes", "value": [SITE, THEIR_SITE] } });
    let sites = |probe: &str| {
        UpdateBy::new(
            row(both_sites.clone()),
            row(json!({ "probeId": probe })),
            InteractionProps::root(),
        )
    };
    assert_eq!(
        update_check(&service, "NetworkSite", sites(GLOBAL_PROBE)).await?,
        Ok(())
    );
    assert_eq!(
        update_check(&service, "NetworkSite", sites(OUR_PROBE)).await?,
        refused(PROBE_NOT_ATTACHABLE_MESSAGE)
    );

    // A rule's group is one on the rule's status page.
    let rule = |page: &str| json!({ "statusPageId": page, "statusPageGroupId": OTHER_PAGE_GROUP, "monitorNamePattern": ".*" });
    assert_eq!(
        create_check(&service, "StatusPageMonitorRule", rule(PAGE), &owner).await?,
        refused("The group this rule adds monitors to belongs to a different status page. Pick a group on the status page the rule is for.")
    );
    assert_eq!(
        create_check(&service, "StatusPageMonitorGroupRule", rule(PAGE), &owner).await?,
        refused("The group this rule adds monitor groups to belongs to a different status page. Pick a group on the status page the rule is for.")
    );
    assert_eq!(
        create_check(&service, "StatusPageMonitorRule", rule(OTHER_PAGE), &owner).await?,
        Ok(())
    );
    // An ID in capital letters is the same page.
    let mut groups = rule(&OTHER_PAGE.to_uppercase());
    groups["monitorGroupNamePattern"] = json!(".*");
    assert_eq!(
        create_check(&service, "StatusPageMonitorGroupRule", groups, &owner).await?,
        Ok(())
    );
    let monitors = rule(&OTHER_PAGE.to_uppercase());
    assert_eq!(
        create_check(&service, "StatusPageMonitorRule", monitors, &owner).await?,
        Ok(())
    );
    let monitors = rule(&PAGE.to_uppercase());
    assert_eq!(
        create_check(&service, "StatusPageMonitorRule", monitors, &owner).await?,
        refused("The group this rule adds monitors to belongs to a different status page. Pick a group on the status page the rule is for.")
    );
    Ok(())
}

/// Monitors given the same parents at once: none of them may be a parent, or depended on by one.
#[tokio::test]
async fn monitors_updated_at_once_close_no_circle() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool, &projects_and_people()).await?;
    seed(&pool, &project_records()).await?;
    let [first, second, parent] = [(); 3].map(|()| Uuid::new_v4().to_string());
    let monitors = |name: &str, ids: &str| {
        format!("INSERT INTO \"Monitor\" (_id, version, \"projectId\", name, slug, \"monitorType\", \"currentMonitorStatusId\") SELECT id, 1, '{PROJECT}', '{name}', id::text, 'Manual', '{MONITOR_STATUS}' FROM {ids}")
    };
    let few = format!("unnest(ARRAY['{first}', '{second}', '{parent}']::uuid[]) AS id");
    let depends = format!("INSERT INTO \"MonitorDependency\" (\"monitorId\", \"dependsOnMonitorId\") VALUES ('{parent}', '{second}')");
    seed(&pool, &[monitors("Few", &few), depends]).await?;
    let service = service(&pool, false)?;
    let both = json!({ "_id": { "_type": "Includes", "value": [first, second] } });
    let given = |parent: &str| {
        let parents = json!({ "dependsOnMonitors": [{ "_id": parent }] });
        UpdateBy::new(row(both.clone()), row(parents), project_owner())
    };
    let circle = "This dependency would create a cycle: one of the selected monitors (or a monitor it depends on) already depends on this monitor.";
    for (parent, answer) in [
        (parent.to_uppercase(), refused(circle)),
        (parent, refused(circle)),
        (second, refused("A monitor cannot depend on itself.")),
        (MONITOR.to_string(), Ok(())),
    ] {
        let check = update_check(&service, "Monitor", given(&parent)).await?;
        assert_eq!(check, answer, "{parent}");
    }

    // More monitors on one level than are read at once: the circle may be behind the others.
    let many = "(SELECT gen_random_uuid() FROM generate_series(1, 10000)) AS many(id)";
    let depends = format!("INSERT INTO \"MonitorDependency\" (\"monitorId\", \"dependsOnMonitorId\") SELECT '{MONITOR}', _id FROM \"Monitor\" WHERE name = 'Many'");
    seed(&pool, &[monitors("Many", many), depends]).await?;
    assert_eq!(
        update_check(&service, "Monitor", given(MONITOR)).await?,
        refused("This dependency graph is too large to verify for cycles. Please reduce the number of monitors sharing one dependency level.")
    );
    Ok(())
}

/// The refusal of SLOs `subject` names that are not the project's.
fn unknown_slos(subject: &str, ids: &str) -> Result<(), DbError> {
    refused(&format!(
        "This {subject} references Service Level Objectives that do not exist in this project: {ids}. Please pick SLOs from this project and try again."
    ))
}

#[tokio::test]
async fn each_service_lets_a_create_through_when_its_references_hold() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool, &projects_and_people()).await?;
    seed(&pool, &probes()).await?;
    seed(&pool, &project_records()).await?;
    let service = service(&pool, false)?;
    let owner = project_owner();
    let root = InteractionProps::root();
    // A person writing in no project: each service leaves the write to its project check.
    let nowhere = InteractionProps::for_user(OWNER, None::<String>);
    let mismatch = refused("Monitor template type must match the monitor type.");
    let cases: Vec<(&str, Value, &InteractionProps, Result<(), DbError>)> = vec![
        // The project's records, under each name, and its SLOs, read by id.
        ("AlertEpisode", json!({ "alertSeverityId": ALERT_SEVERITY }), &owner, Ok(())),
        ("Alert", json!({ "labels": [LABEL], "serviceLevelObjectives": [{ "_id": SLO }] }), &owner, Ok(())),
        ("Alert", json!({ "serviceLevelObjectives": ["nope", SLO] }), &owner, unknown_slos("alert", "\"nope\"")),
        ("Incident", json!({ "serviceLevelObjectives": ["nope"] }), &owner, unknown_slos("incident", "\"nope\"")),
        // A monitor's template is one of the project's, of the monitor's type.
        ("Monitor", json!({ "monitorTemplateId": MONITOR_TEMPLATE, "monitorType": "Manual" }), &owner, Ok(())),
        ("Monitor", json!({ "monitorTemplateId": MONITOR_TEMPLATE, "monitorType": "API" }), &owner, mismatch.clone()),
        ("Monitor", json!({ "monitorTemplateId": MONITOR_TEMPLATE }), &owner, mismatch),
        // An SLO rule's routing: an owner user named in both lists is asked about once.
        (
            "ServiceLevelObjectiveBurnRateRule",
            burn_rate_rule(json!({
                "serviceLevelObjectiveId": SLO,
                "alertSeverityId": ALERT_SEVERITY,
                "alertLabels": [LABEL],
                "alertOwnerUsers": [OWNER],
                "incidentOwnerUsers": [OWNER.to_uppercase()],
            })),
            &owner,
            Ok(()),
        ),
        (
            "ServiceLevelObjectiveErrorBudgetPolicyTier",
            json!({ "name": "Freeze", "thresholdPercentage": 25, "whatWeDo": "Release fixes only.", "incidentLabels": [{ "_id": LABEL }] }),
            &owner,
            Ok(()),
        ),
        ("ServiceLevelObjectiveBurnRateRule", burn_rate_rule(json!({ "serviceLevelObjectiveId": MISSING, "alertLabels": [MISSING] })), &root, Ok(())),
        // A status page rule's page alone; a group no project holds, where there is no project.
        ("StatusPageMonitorRule", json!({ "statusPageId": PAGE, "monitorNamePattern": ".*" }), &owner, Ok(())),
        ("StatusPageMonitorGroupRule", json!({ "statusPageId": PAGE, "statusPageGroupId": MISSING, "monitorGroupNamePattern": ".*" }), &root, Ok(())),
        // SSO teams: none, or one given alone.
        ("ProjectSSO", json!({}), &owner, Ok(())),
        ("ProjectOIDC", json!({ "teams": TEAM }), &owner, Ok(())),
        ("TeamComplianceSetting", json!({ "teamId": TEAM, "ruleType": "HasNotificationCallMethod", "incidentSeverities": [INCIDENT_SEVERITY], "alertSeverities": [{ "_id": ALERT_SEVERITY }] }), &owner, Ok(())),
        ("DatabaseServerEndpoint", json!({ "databaseServerId": DATABASE, "endpoint": "orders-db.example.com" }), &owner, Ok(())),
        // An import rule's templates, as the person may read them; OneUptime needs a project.
        ("NetworkDeviceAutoImportRule", json!({ "monitorTemplateId": MONITOR_TEMPLATE, "oidTemplateId": OID_TEMPLATE }), &owner, Ok(())),
        (
            "NetworkDeviceAutoImportRule",
            json!({ "monitorTemplate": { "_id": MONITOR_TEMPLATE } }),
            &root,
            refused("A project is required when selecting a monitor template."),
        ),
        ("NetworkDeviceAutoImportRule", json!({ "monitorTemplateId": MONITOR_TEMPLATE, "projectId": PROJECT }), &root, Ok(())),
        ("NetworkDeviceAutoImportRule", json!({ "oidTemplateId": OID_TEMPLATE }), &root, Ok(())),
        ("NetworkSiteAssignmentRule", json!({ "siteId": SITE }), &owner, Ok(())),
        ("PacketCapture", json!({ "networkDeviceId": DEVICE }), &owner, Ok(())),
        // An episode member or a link names what the person may read, one end or both.
        ("AlertEpisodeMember", json!({ "alertEpisodeId": ALERT_EPISODE }), &owner, Ok(())),
        ("AlertEpisodeMember", json!({ "alertEpisodeId": ALERT_EPISODE, "alertId": ALERT }), &owner, Ok(())),
        ("IncidentAlert", json!({ "incidentId": INCIDENT }), &owner, Ok(())),
        // A connection test's two names for what it tests must agree.
        (
            "HostConnectionTest",
            json!({ "hostId": MISSING, "host": { "_id": ALSO_MISSING } }),
            &owner,
            refused("Conflicting host references were provided. hostId and host are names for the same field and must hold the same value: send only one of them, or the same id in each."),
        ),
        // What a write does not name, or names in no project, the service does not check.
        ("DatabaseServerEndpoint", json!({}), &root, Ok(())),
        ("VMwareHealthRuleOverride", json!({}), &owner, Ok(())),
        ("KubernetesCluster", json!({}), &owner, Ok(())),
        ("NetworkSiteAssignmentRule", json!({}), &owner, Ok(())),
        (
            "StatusPageMonitorRule",
            json!({}),
            &owner,
            refused("Status Page ID is required to create a status page monitor rule."),
        ),
        ("MonitorProbe", json!({}), &owner, Ok(())),
        ("TelemetryIngestionTeamLabelBudget", json!({ "teamId": MISSING }), &nowhere, Ok(())),
        // A compliance rule is a team's of a project, before any of its severities is read.
        (
            "TeamComplianceSetting",
            json!({ "teamId": TEAM, "ruleType": "HasNotificationCallMethod", "incidentSeverities": [MISSING] }),
            &nowhere,
            refused("Project ID is required."),
        ),
        ("AlertEpisodeMember", json!({ "alertEpisodeId": MISSING }), &nowhere, Ok(())),
        ("IncidentAlert", json!({ "incidentId": MISSING }), &nowhere, Ok(())),
        ("Host", json!({ "collectionProbeId": THEIR_PROBE }), &nowhere, Ok(())),
    ];
    for (table_name, data, props, expected) in cases {
        let said = create_check(&service, table_name, data.clone(), props).await?;
        assert_eq!(said, expected, "{table_name} {data}");
    }
    Ok(())
}

#[tokio::test]
async fn each_service_checks_what_an_update_names_where_it_writes() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool, &projects_and_people()).await?;
    seed(&pool, &probes()).await?;
    seed(&pool, &project_records()).await?;
    let service = service(&pool, false)?;
    let owner = project_owner();
    let root = InteractionProps::root();
    let by_id = |record: &str, data: Value, props: &InteractionProps| {
        Uuid::parse_str(record).map(|id| UpdateBy::by_id(id, row(data), props.clone()))
    };
    let adding = |record: &str, list: &str, id: &str| -> Result<UpdateBy, uuid::Error> {
        let mut update_by = by_id(record, json!({}), &owner)?;
        let change = ListChange {
            add: vec![Uuid::parse_str(id)?],
            remove: vec![],
        };
        update_by.list_changes = Some(BTreeMap::from([(list.to_string(), change)]));
        Ok(update_by)
    };
    let mut held_label_and_owner = adding(BURN_RATE_RULE, "incidentOwnerUsers", OWNER)?;
    held_label_and_owner
        .data
        .insert("alertLabels".to_string(), json!([{ "_id": LABEL }]));
    let cases: Vec<(&str, UpdateBy, Result<(), DbError>)> = vec![
        // What the update names, or nothing the service checks.
        ("Alert", by_id(ALERT, json!({ "title": "Disk full" }), &owner)?, Ok(())),
        ("Alert", by_id(ALERT, json!({ "serviceLevelObjectives": [{ "_id": SLO }] }), &owner)?, Ok(())),
        ("AlertEpisode", by_id(ALERT_EPISODE, json!({ "alertSeverityId": ALERT_SEVERITY }), &owner)?, Ok(())),
        (
            "AlertEpisode",
            by_id(ALERT_EPISODE, json!({ "alertSeverityId": MISSING }), &root)?,
            not_in_project("alert episode", "Alert Severity", MISSING),
        ),
        ("IncidentAlert", by_id(MISSING, json!({ "incidentId": MISSING }), &owner)?, Ok(())),
        ("PacketCapture", by_id(MISSING, json!({ "probeId": MISSING }), &owner)?, Ok(())),
        // A monitor's template, of the type of each monitor the update writes.
        ("Monitor", by_id(MONITOR, json!({ "monitorTemplateId": MONITOR_TEMPLATE }), &owner)?, Ok(())),
        ("Monitor", by_id(MONITOR, json!({ "name": "API v2" }), &owner)?, Ok(())),
        (
            "Monitor",
            by_id(MONITOR, json!({ "monitorTemplate": { "_id": MISSING } }), &root)?,
            refused("Monitor template not found."),
        ),
        // An SLO rule's SLO and severities in each project it writes; its routing, but what
        // the rules hold already.
        (
            "ServiceLevelObjectiveBurnRateRule",
            by_id(BURN_RATE_RULE, json!({ "serviceLevelObjectiveId": MISSING }), &owner)?,
            unknown_slos("SLO burn rate rule", &format!("\"{MISSING}\"")),
        ),
        (
            "ServiceLevelObjectiveBurnRateRule",
            by_id(BURN_RATE_RULE, json!({ "alertSeverityId": MISSING }), &root)?,
            not_in_project("SLO burn rate rule", "Alert Severity", MISSING),
        ),
        (
            "ServiceLevelObjectiveBurnRateRule",
            by_id(BURN_RATE_RULE, json!({ "alertLabels": [{ "_id": LABEL }, { "_id": MISSING }] }), &owner)?,
            not_in_project("SLO burn rate rule", "Label", MISSING),
        ),
        ("ServiceLevelObjectiveBurnRateRule", held_label_and_owner, Ok(())),
        ("ServiceLevelObjectiveBurnRateRule", by_id(BURN_RATE_RULE, json!({ "name": "Slow burn" }), &owner)?, Ok(())),
        // A status page rule's group is on the page of each rule.
        (
            "StatusPageMonitorRule",
            by_id(STATUS_RULE, json!({ "statusPageGroupId": OTHER_PAGE_GROUP }), &owner)?,
            refused("The group this rule adds monitors to belongs to a different status page. Pick a group on the status page the rule is for."),
        ),
        ("StatusPageMonitorRule", by_id(STATUS_RULE, json!({ "name": "All APIs" }), &owner)?, Ok(())),
        ("StatusPageMonitorRule", by_id(STATUS_RULE, json!({ "statusPageGroupId": PAGE_GROUP }), &owner)?, Ok(())),
        // Severities and teams, written or added.
        (
            "TeamComplianceSetting",
            by_id(COMPLIANCE, json!({ "alertSeverities": [MISSING] }), &owner)?,
            refused("One or more of the selected alert severities do not exist in this project."),
        ),
        ("TeamComplianceSetting", adding(COMPLIANCE, "alertSeverities", ALERT_SEVERITY)?, Ok(())),
        ("TeamComplianceSetting", by_id(COMPLIANCE, json!({ "ruleType": "HasNotificationSMSMethod" }), &owner)?, Ok(())),
        ("ProjectSSO", by_id(SSO, json!({ "teams": [{ "_id": TEAM }] }), &owner)?, Ok(())),
        (
            "ProjectSSO",
            adding(SSO, "teams", MISSING)?,
            refused("One or more of the teams you picked are not in this project."),
        ),
        ("ProjectSSO", by_id(SSO, json!({ "name": "Okta EU" }), &owner)?, Ok(())),
        // A device's, a site rule's, a cluster's and a collector's references.
        ("NetworkDevice", by_id(DEVICE, json!({ "probeId": THEIR_PROBE }), &owner)?, refused(PROBE_NOT_ATTACHABLE_MESSAGE)),
        ("NetworkDevice", by_id(DEVICE, json!({ "name": "Core 2" }), &owner)?, Ok(())),
        (
            "NetworkDeviceAutoImportRule",
            by_id(IMPORT_RULE, json!({ "oidTemplateId": OID_TEMPLATE, "monitorTemplateId": MONITOR_TEMPLATE }), &owner)?,
            Ok(()),
        ),
        (
            "NetworkDeviceAutoImportRule",
            by_id(IMPORT_RULE, json!({ "monitorTemplateId": MONITOR_TEMPLATE, "isExclusion": true }), &root)?,
            refused("Exclusion rules cannot select a monitor template."),
        ),
        ("NetworkDeviceAutoImportRule", by_id(IMPORT_RULE, json!({ "oidTemplateId": OID_TEMPLATE }), &owner)?, Ok(())),
        ("KubernetesCluster", by_id(CLUSTER, json!({ "aiAccessRunnerId": RUNNER }), &owner)?, Ok(())),
        (
            "KubernetesCluster",
            by_id(MISSING, json!({ "aiAccessRunnerId": RUNNER }), &root)?,
            refused("The project of this Kubernetes cluster could not be resolved, so its AI access Runner cannot be checked."),
        ),
        ("KubernetesCluster", by_id(CLUSTER, json!({ "name": "Prod EU" }), &owner)?, Ok(())),
        (
            "NetworkSiteAssignmentRule",
            by_id(SITE_RULE, json!({ "siteId": MISSING }), &owner)?,
            refused("This network site assignment rule's site is not in this project. Please pick a site from this project and try again."),
        ),
        ("NetworkSiteAssignmentRule", by_id(SITE_RULE, json!({ "siteId": SITE }), &owner)?, Ok(())),
        ("NetworkSiteAssignmentRule", by_id(SITE_RULE, json!({ "priority": 2 }), &owner)?, Ok(())),
        ("Host", by_id(HOST, json!({ "collectionProbeId": THEIR_PROBE }), &owner)?, refused(PROBE_OF_ANOTHER_PROJECT_MESSAGE)),
        ("Host", by_id(HOST, json!({ "collectionProbeId": null }), &owner)?, Ok(())),
        ("Host", by_id(HOST, json!({ "collectionProbeId": OUR_PROBE }), &owner)?, Ok(())),
        ("Host", by_id(HOST, json!({ "name": "web-2" }), &owner)?, Ok(())),
    ];
    for (table_name, update_by, expected) in cases {
        let data = Value::Object(update_by.data.clone());
        let said = update_check(&service, table_name, update_by).await?;
        assert_eq!(said, expected, "{table_name} {data}");
    }
    Ok(())
}

#[tokio::test]
async fn a_record_the_person_may_not_read_is_refused_and_a_failed_read_is_not() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool, &projects_and_people()).await?;
    seed(&pool, &project_records()).await?;
    let service = service(&pool, false)?;
    let member = json!({ "alertEpisodeId": ALERT_EPISODE });
    let unreadable =
        "The episode to add the alert to does not exist in this project, or you do not have access to it.";

    // A person of no role in the project may not read the episode.
    let stranger = InteractionProps::for_user(STRANGER, Some(PROJECT));
    let said = create_check(&service, "AlertEpisodeMember", member.clone(), &stranger).await?;
    assert_eq!(said, refused(unreadable));

    // A read the database fails is that failure, not a refusal of the episode.
    pool.close().await;
    let said = create_check(&service, "AlertEpisodeMember", member, &project_owner()).await?;
    assert!(matches!(said, Err(DbError::Database(_))), "{said:?}");
    Ok(())
}

/// Private alerts and episodes TEAM owns, and MEMBER in it, who reads through it.
fn private_records() -> Vec<String> {
    let insert = |table: &str, columns: &str, values: String| {
        format!(
            "INSERT INTO \"{table}\" (_id, version, \"projectId\", {columns}) VALUES ('{}', 1, '{PROJECT}', {values})",
            Uuid::new_v4()
        )
    };
    let record = |table: &str, id: &str, columns: &str, values: &str| {
        format!(
            "INSERT INTO \"{table}\" (_id, version, \"projectId\", \"isPrivate\", {columns}) VALUES ('{id}', 1, '{PROJECT}', true, {values})"
        )
    };
    vec![
        format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{MEMBER}', 1, 'member@example.com', 'member')"),
        format!("INSERT INTO \"Team\" (_id, version, \"projectId\", name, slug) VALUES ('{OTHER_TEAM}', 1, '{PROJECT}', 'Support', 'support')"),
        insert("TeamMember", "\"teamId\", \"userId\", \"hasAcceptedInvitation\"", format!("'{TEAM}', '{MEMBER}', true")),
        record("Alert", PRIVATE_ALERT, "title, \"alertSeverityId\", \"currentAlertStateId\"", &format!("'Card data', '{ALERT_SEVERITY}', '{ALERT_STATE}'")),
        record("AlertEpisode", PRIVATE_ALERT_EPISODE, "title, \"currentAlertStateId\"", &format!("'Card data', '{ALERT_STATE}'")),
        record("IncidentEpisode", PRIVATE_INCIDENT_EPISODE, "title, \"currentIncidentStateId\"", &format!("'Card data', '{INCIDENT_STATE}'")),
        insert("AlertOwnerTeam", "\"teamId\", \"alertId\"", format!("'{TEAM}', '{PRIVATE_ALERT}'")),
        insert("AlertEpisodeOwnerTeam", "\"teamId\", \"alertEpisodeId\"", format!("'{TEAM}', '{PRIVATE_ALERT_EPISODE}'")),
        insert("IncidentEpisodeOwnerTeam", "\"teamId\", \"incidentEpisodeId\"", format!("'{TEAM}', '{PRIVATE_INCIDENT_EPISODE}'")),
    ]
}

/// MEMBER, reading what TEAM owns through it, adding to episodes and linking alerts through
/// `writing_through`.
fn member(writing_through: &str) -> InteractionProps {
    let mut props = InteractionProps::for_user(MEMBER, Some(PROJECT));
    props.current_plan = Some(PlanType::Enterprise);
    let reads = [
        "ReadAlert",
        "ReadAlertEpisode",
        "ReadProjectIncident",
        "ReadIncidentEpisode",
    ];
    let writes = [
        "CreateAlertEpisodeMember",
        "CreateIncidentEpisodeMember",
        "CreateIncidentAlert",
    ];
    let rows = reads
        .into_iter()
        .map(|permission| (permission, TEAM))
        .chain(
            writes
                .into_iter()
                .map(|permission| (permission, writing_through)),
        )
        .map(|(permission, team)| UserPermission::allow(permission).with_team(team, None::<String>))
        .collect();
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: rows,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// AlertEpisodeMemberService.assertEpisodeReached and IncidentAlertService's: a private episode
/// is added to, and a private alert linked, only through the teams that own it and the people
/// named as its owners - not through a team that lets its member read it and another that lets
/// them write.
#[tokio::test]
async fn a_private_episode_or_alert_is_added_to_or_linked_only_through_its_owners() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool, &projects_and_people()).await?;
    seed(&pool, &project_records()).await?;
    seed(&pool, &private_records()).await?;
    let service = service(&pool, false)?;
    let not_owning = member(OTHER_TEAM);
    let owning = member(TEAM);
    let not_reached = |message: String| Err(DbError::NotAuthorized(message));
    let cases: Vec<(&str, Value, Result<(), DbError>)> = vec![
        (
            "AlertEpisodeMember",
            json!({ "alertEpisodeId": PRIVATE_ALERT_EPISODE, "alertId": ALERT }),
            not_reached(format!("You do not have permission to add alerts to this episode. {PRIVATE_WRITE_REASON}")),
        ),
        (
            "IncidentEpisodeMember",
            json!({ "incidentEpisodeId": PRIVATE_INCIDENT_EPISODE, "incidentId": INCIDENT }),
            not_reached(format!("You do not have permission to add incidents to this episode. {PRIVATE_WRITE_REASON}")),
        ),
        (
            "IncidentAlert",
            json!({ "incidentId": INCIDENT, "alertId": PRIVATE_ALERT }),
            not_reached(format!(
                "You do not have permission to link this alert to an incident. {}",
                private_parent_write_reason("alert")
            )),
        ),
        ("AlertEpisodeMember", json!({ "alertEpisodeId": ALERT_EPISODE, "alertId": ALERT }), Ok(())),
        // What is added to an episode is read, not reached: a private alert its reader adds.
        ("AlertEpisodeMember", json!({ "alertEpisodeId": ALERT_EPISODE, "alertId": PRIVATE_ALERT }), Ok(())),
        // And with no episode named, only what is added is asked about.
        ("AlertEpisodeMember", json!({ "alertId": PRIVATE_ALERT }), Ok(())),
        ("IncidentAlert", json!({ "incidentId": INCIDENT, "alertId": ALERT }), Ok(())),
    ];
    for (table_name, data, expected) in cases {
        let said = create_check(&service, table_name, data.clone(), &not_owning).await?;
        assert_eq!(said, expected, "{table_name} {data}");
        let said = create_check(&service, table_name, data.clone(), &owning).await?;
        assert_eq!(said, Ok(()), "{table_name} {data} through its owners");
    }
    Ok(())
}

/// Mimics `ou-domain-incidents`' `IncidentService.onBeforeCreate` (#14245): takes over the base
/// `ServiceReferenceHooks::on_before_create` step, copies template fields into `create_by.data`,
/// calls `check_create_for_table` on the merged payload, and only then takes a counter number.
struct IncidentTemplateTakeoverHook {
    template_fields: PgRow,
    counter: Arc<AtomicU64>,
}

#[async_trait]
impl ModelHooks for IncidentTemplateTakeoverHook {
    fn takes_over_base_on_before_create(&self) -> bool {
        true
    }

    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        for (key, val) in &self.template_fields {
            create_by
                .data
                .entry(key.clone())
                .or_insert_with(|| val.clone());
        }
        check_create_for_table(ctx, &create_by).await?;
        let next = self.counter.fetch_add(1, Ordering::SeqCst) + 1;
        create_by
            .data
            .insert("incidentNumber".to_string(), json!(next));
        Ok(OnCreate::new(create_by))
    }
}

#[tokio::test]
async fn incident_template_references_are_checked_after_template_merge_and_before_taking_number(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool, &projects_and_people()).await?;
    seed(&pool, &project_records()).await?;

    assert!(has_takeover("Incident"));
    assert!(has_takeover("Alert"));
    assert!(!has_takeover("Label"));

    // Baseline service (without Incident own hook) to capture Node's direct refusal wording.
    let baseline = service(&pool, false)?;
    let incident = table("Incident")?;
    let owner = project_owner();

    let direct_label_err = baseline
        .create(
            incident,
            row(json!({
                "title": "Direct bad label",
                "currentIncidentStateId": INCIDENT_STATE,
                "incidentSeverityId": INCIDENT_SEVERITY,
                "labels": [THEIR_LABEL],
            })),
            &owner,
            Vec::new(),
        )
        .await
        .err()
        .ok_or("expected direct cross-project label refusal")?;

    let direct_sev_err = baseline
        .create(
            incident,
            row(json!({
                "title": "Direct missing severity",
                "currentIncidentStateId": INCIDENT_STATE,
                "incidentSeverityId": MISSING,
            })),
            &owner,
            Vec::new(),
        )
        .await
        .err()
        .ok_or("expected direct missing severity refusal")?;

    // Helper that wires `register_model_hooks` + `IncidentTemplateTakeoverHook` on `Incident`.
    let make_service = |template_fields: Value,
                        counter: Arc<AtomicU64>|
     -> Result<PgService, Box<dyn std::error::Error>> {
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(&mut hooks, &ModelHookDeps::default())?;
        hooks.register(
            "Incident",
            Arc::new(IncidentTemplateTakeoverHook {
                template_fields: row(template_fields),
                counter,
            }),
        )?;
        Ok(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                rbac: RbacEngine::new(),
                hooks,
                ..PgServiceConfig::default()
            },
        ))
    };

    // 1. Cross-project label copied from template -> refused in exact same words as direct,
    //    and counter takes NO number!
    let counter = Arc::new(AtomicU64::new(0));
    let svc_bad_label = make_service(
        json!({
            "incidentSeverityId": INCIDENT_SEVERITY,
            "labels": [THEIR_LABEL],
        }),
        counter.clone(),
    )?;
    let template_label_err = svc_bad_label
        .create(
            incident,
            row(json!({
                "title": "From template with bad label",
                "currentIncidentStateId": INCIDENT_STATE,
            })),
            &owner,
            Vec::new(),
        )
        .await
        .err()
        .ok_or("expected template cross-project label refusal")?;
    assert_eq!(template_label_err, direct_label_err);
    assert_eq!(counter.load(Ordering::SeqCst), 0);

    // 2. Missing severity copied from template -> refused in exact same words as direct,
    //    and counter takes NO number!
    let svc_bad_sev = make_service(
        json!({
            "incidentSeverityId": MISSING,
            "labels": [LABEL],
        }),
        counter.clone(),
    )?;
    let template_sev_err = svc_bad_sev
        .create(
            incident,
            row(json!({
                "title": "From template with bad severity",
                "currentIncidentStateId": INCIDENT_STATE,
            })),
            &owner,
            Vec::new(),
        )
        .await
        .err()
        .ok_or("expected template missing severity refusal")?;
    assert_eq!(template_sev_err, direct_sev_err);
    assert_eq!(counter.load(Ordering::SeqCst), 0);

    // 3. Valid template references -> passes check_create_for_table and takes number 1!
    let svc_ok = make_service(
        json!({
            "incidentSeverityId": INCIDENT_SEVERITY,
            "labels": [LABEL],
        }),
        counter.clone(),
    )?;
    let created = svc_ok
        .create(
            incident,
            row(json!({
                "title": "From valid template",
                "currentIncidentStateId": INCIDENT_STATE,
            })),
            &owner,
            Vec::new(),
        )
        .await?;
    assert_eq!(counter.load(Ordering::SeqCst), 1);
    assert_eq!(created.record.get("incidentNumber"), Some(&json!(1)));

    // 4. Every other table in TAKEOVERS (e.g. Alert) keeps its base ServiceReferenceHooks check!
    let alert_err = svc_ok
        .create(
            table("Alert")?,
            row(json!({
                "title": "Bad alert label",
                "currentAlertStateId": ALERT_STATE,
                "alertSeverityId": ALERT_SEVERITY,
                "labels": [THEIR_LABEL],
            })),
            &owner,
            Vec::new(),
        )
        .await
        .err()
        .ok_or("expected Alert base reference refusal")?;
    assert!(matches!(alert_err, DbError::BadData(_)), "{alert_err:?}");
    Ok(())
}
