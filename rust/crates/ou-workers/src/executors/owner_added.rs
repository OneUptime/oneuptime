//! The owner-added notifications: whoever is made an owner of a record, by name or with a team,
//! is told so in Node's words (Node's `<Record>Owners/SendOwnerAddedNotification` jobs,
//! `ResourceOwnersAdded` and `OwnersAdded`).
//!
//! Each run reads the owner rows not yet told of, team rows before person rows, and takes them
//! record by record, as Node's `OwnerNotificationBacklog.forEachGroupToNotify` did: each person
//! of the record's new rows is told once - the members of a team, and the person of a person
//! row - and only a member of the project is told (`TeamMemberService.filterUsersToProjectMembers`).
//! A row is marked told once telling its people did not fail to send; a person told is never
//! told again (`OwnerNotificationDelivery`). None of them writes a feed item: Node's did not.

use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::owner_notifications::{
    build_whatsapp_payload, load_user_language, mark_bool_column_true, render_safe_markdown,
    start_telling_owner, DeliveryRowParams, OwnerDeliveryOutcome, BATCH_LIMIT, OWNERS_TOLD_AT_ONCE,
};
use crate::executors::support::{failed, ExecutorDeps};
use crate::monitor_destination::monitor_destination_info;
use crate::owner_dispatch::OwnerNotificationKind;
use crate::owner_words::{call, owner_added_push_tag, sms, OwnerPush};
use crate::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService, UserWhatsAppPayload, EVENT_AI_AGENT_OWNER_ADDED,
    EVENT_ALERT_EPISODE_OWNER_ADDED, EVENT_ALERT_OWNER_ADDED, EVENT_DASHBOARD_OWNER_ADDED,
    EVENT_DATA_ASSET_OWNER_ADDED, EVENT_DATA_PIPELINE_OWNER_ADDED, EVENT_DATA_STORE_OWNER_ADDED,
    EVENT_INCIDENT_EPISODE_OWNER_ADDED, EVENT_INCIDENT_OWNER_ADDED,
    EVENT_INCOMING_CALL_POLICY_OWNER_ADDED, EVENT_MONITOR_GROUP_OWNER_ADDED,
    EVENT_MONITOR_OWNER_ADDED, EVENT_ON_CALL_POLICY_OWNER_ADDED,
    EVENT_ON_CALL_SCHEDULE_OWNER_ADDED, EVENT_PROBE_OWNER_ADDED, EVENT_RUNBOOK_OWNER_ADDED,
    EVENT_RUNNER_OWNER_ADDED, EVENT_SCHEDULED_MAINTENANCE_OWNER_ADDED,
    EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED, EVENT_SLO_OWNER_ADDED,
    EVENT_STATUS_PAGE_OWNER_ADDED, EVENT_WORKFLOW_OWNER_ADDED,
};
use chrono::{DateTime, Utc};
use futures::{stream, StreamExt};
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_markdown::SafeHtml;
use ou_notifications::email_color::template_variables;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::whatsapp_templates::WhatsAppTemplateId;
use ou_runtime::job_failures::one_failed;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use uuid::Uuid;

/// What a job's notification says, by the kind of record it is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OwnerAddedWords {
    /// `runResourceOwnerAddedJob`: "You have been added as an owner of the {noun} {name}".
    Resource {
        /// `noun`, as a sentence says it ("Kubernetes cluster").
        noun: &'static str,
        /// `title`, as a heading says it ("Kubernetes Cluster").
        title: &'static str,
        /// The record's page under the project in the dashboard, before its id.
        path: &'static str,
        /// `ownershipNote`: what the owner is told of, when the job says.
        ownership_note: Option<&'static str>,
    },
    /// A cloud resource, named by its kind: an app platform's environment, or a resource.
    CloudResource,
    /// A data observability table.
    DataAsset,
    /// A data observability pipeline.
    DataPipeline,
    /// A data store.
    DataStore,
    /// An AI agent.
    AiAgent,
    /// A probe.
    Probe,
    /// A status page.
    StatusPage,
    /// A service level objective.
    Slo,
    /// An incident.
    Incident,
    /// An alert.
    Alert,
    /// An incident episode.
    IncidentEpisode,
    /// An alert episode.
    AlertEpisode,
    /// A scheduled maintenance event.
    ScheduledMaintenance,
    /// A monitor.
    Monitor,
}

/// One owner-added job: its owner tables, the record they own, and its words.
#[derive(Debug, Clone, Copy)]
pub(crate) struct OwnerAddedSpec {
    /// The job's name.
    pub job_name: &'static str,
    /// Its `OwnerNotificationDelivery` kind.
    pub kind: OwnerNotificationKind,
    /// The notification setting it is sent by.
    pub event_type: &'static str,
    /// The table of the record owned.
    pub record_table: &'static str,
    /// The table of its owners by name.
    pub owner_user_table: &'static str,
    /// The table of its owners by team.
    pub owner_team_table: &'static str,
    /// The owner tables' column naming the record.
    pub record_column: &'static str,
    /// What it says.
    pub words: OwnerAddedWords,
    /// Whether the owner's notification setting is made when they have none
    /// (`UserNotificationSettingService.ensureSettingExistsForUser`).
    pub ensures_setting: bool,
}

struct OwnerTables {
    record_table: &'static str,
    owner_user_table: &'static str,
    owner_team_table: &'static str,
    record_column: &'static str,
}

const fn tables(
    record_table: &'static str,
    owner_user_table: &'static str,
    owner_team_table: &'static str,
    record_column: &'static str,
) -> OwnerTables {
    OwnerTables {
        record_table,
        owner_user_table,
        owner_team_table,
        record_column,
    }
}

struct ResourceCopy {
    noun: &'static str,
    title: &'static str,
    path: &'static str,
    ownership_note: Option<&'static str>,
}

const fn copy(
    noun: &'static str,
    title: &'static str,
    path: &'static str,
    ownership_note: Option<&'static str>,
) -> ResourceCopy {
    ResourceCopy {
        noun,
        title,
        path,
        ownership_note,
    }
}

const fn spec(
    job_name: &'static str,
    kind: OwnerNotificationKind,
    event_type: &'static str,
    tbl: OwnerTables,
    words: OwnerAddedWords,
    ensures_setting: bool,
) -> OwnerAddedSpec {
    OwnerAddedSpec {
        job_name,
        kind,
        event_type,
        record_table: tbl.record_table,
        owner_user_table: tbl.owner_user_table,
        owner_team_table: tbl.owner_team_table,
        record_column: tbl.record_column,
        words,
        ensures_setting,
    }
}

/// A `runResourceOwnerAddedJob` job.
const fn resource(
    job_name: &'static str,
    kind: OwnerNotificationKind,
    event_type: &'static str,
    tbl: OwnerTables,
    res: ResourceCopy,
) -> OwnerAddedSpec {
    spec(
        job_name,
        kind,
        event_type,
        tbl,
        OwnerAddedWords::Resource {
            noun: res.noun,
            title: res.title,
            path: res.path,
            ownership_note: res.ownership_note,
        },
        true,
    )
}

use OwnerNotificationKind as K;

/// Every owner-added job.
pub(crate) const OWNER_ADDED_SPECS: &[OwnerAddedSpec] = &[
    spec("IncidentOwner:SendOwnerAddedEmail", K::IncidentOwnerAdded, EVENT_INCIDENT_OWNER_ADDED, tables("Incident", "IncidentOwnerUser", "IncidentOwnerTeam", "incidentId"), OwnerAddedWords::Incident, false),
    spec("AlertOwner:SendOwnerAddedEmail", K::AlertOwnerAdded, EVENT_ALERT_OWNER_ADDED, tables("Alert", "AlertOwnerUser", "AlertOwnerTeam", "alertId"), OwnerAddedWords::Alert, false),
    spec("IncidentEpisodeOwner:SendOwnerAddedEmail", K::IncidentEpisodeOwnerAdded, EVENT_INCIDENT_EPISODE_OWNER_ADDED, tables("IncidentEpisode", "IncidentEpisodeOwnerUser", "IncidentEpisodeOwnerTeam", "incidentEpisodeId"), OwnerAddedWords::IncidentEpisode, false),
    spec("AlertEpisodeOwner:SendOwnerAddedEmail", K::AlertEpisodeOwnerAdded, EVENT_ALERT_EPISODE_OWNER_ADDED, tables("AlertEpisode", "AlertEpisodeOwnerUser", "AlertEpisodeOwnerTeam", "alertEpisodeId"), OwnerAddedWords::AlertEpisode, false),
    spec("ScheduledMaintenanceOwner:SendOwnerAddedEmail", K::ScheduledMaintenanceOwnerAdded, EVENT_SCHEDULED_MAINTENANCE_OWNER_ADDED, tables("ScheduledMaintenance", "ScheduledMaintenanceOwnerUser", "ScheduledMaintenanceOwnerTeam", "scheduledMaintenanceId"), OwnerAddedWords::ScheduledMaintenance, false),
    spec("MonitorOwner:SendOwnerAddedEmail", K::MonitorOwnerAdded, EVENT_MONITOR_OWNER_ADDED, tables("Monitor", "MonitorOwnerUser", "MonitorOwnerTeam", "monitorId"), OwnerAddedWords::Monitor, false),
    spec("StatusPageOwner:SendOwnerAddedEmail", K::StatusPageOwnerAdded, EVENT_STATUS_PAGE_OWNER_ADDED, tables("StatusPage", "StatusPageOwnerUser", "StatusPageOwnerTeam", "statusPageId"), OwnerAddedWords::StatusPage, false),
    spec("AIAgentOwner:SendOwnerAddedEmail", K::AIAgentOwnerAdded, EVENT_AI_AGENT_OWNER_ADDED, tables("AIAgent", "AIAgentOwnerUser", "AIAgentOwnerTeam", "aiAgentId"), OwnerAddedWords::AiAgent, false),
    spec("ProbeOwner:SendOwnerAddedEmail", K::ProbeOwnerAdded, EVENT_PROBE_OWNER_ADDED, tables("Probe", "ProbeOwnerUser", "ProbeOwnerTeam", "probeId"), OwnerAddedWords::Probe, false),
    spec("SloOwners:SendOwnerAddedNotification", K::ServiceLevelObjectiveOwnerAdded, EVENT_SLO_OWNER_ADDED, tables("ServiceLevelObjective", "ServiceLevelObjectiveOwnerUser", "ServiceLevelObjectiveOwnerTeam", "serviceLevelObjectiveId"), OwnerAddedWords::Slo, true),
    spec("DataAssetOwner:SendOwnerAddedNotification", K::DataAssetOwnerAdded, EVENT_DATA_ASSET_OWNER_ADDED, tables("DataAsset", "DataAssetOwnerUser", "DataAssetOwnerTeam", "dataAssetId"), OwnerAddedWords::DataAsset, true),
    spec("DataPipelineOwner:SendOwnerAddedNotification", K::DataPipelineOwnerAdded, EVENT_DATA_PIPELINE_OWNER_ADDED, tables("DataPipeline", "DataPipelineOwnerUser", "DataPipelineOwnerTeam", "dataPipelineId"), OwnerAddedWords::DataPipeline, true),
    spec("DataStoreOwner:SendOwnerAddedNotification", K::DataStoreOwnerAdded, EVENT_DATA_STORE_OWNER_ADDED, tables("DataStore", "DataStoreOwnerUser", "DataStoreOwnerTeam", "dataStoreId"), OwnerAddedWords::DataStore, true),
    resource("CephClusterOwner:SendOwnerAddedNotification", K::CephClusterOwnerAdded, EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED, tables("CephCluster", "CephClusterOwnerUser", "CephClusterOwnerTeam", "cephClusterId"), copy("Ceph cluster", "Ceph Cluster", "ceph", None)),
    spec("CloudResourceOwner:SendOwnerAddedNotification", K::CloudResourceOwnerAdded, EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED, tables("CloudResource", "CloudResourceOwnerUser", "CloudResourceOwnerTeam", "cloudResourceId"), OwnerAddedWords::CloudResource, true),
    resource("DashboardOwner:SendOwnerAddedNotification", K::DashboardOwnerAdded, EVENT_DASHBOARD_OWNER_ADDED, tables("Dashboard", "DashboardOwnerUser", "DashboardOwnerTeam", "dashboardId"), copy("dashboard", "Dashboard", "dashboards", None)),
    resource("DatabaseServerOwner:SendOwnerAddedNotification", K::DatabaseServerOwnerAdded, EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED, tables("DatabaseServer", "DatabaseServerOwnerUser", "DatabaseServerOwnerTeam", "databaseServerId"), copy("database", "Database", "databases", None)),
    resource("DockerHostOwner:SendOwnerAddedNotification", K::DockerHostOwnerAdded, EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED, tables("DockerHost", "DockerHostOwnerUser", "DockerHostOwnerTeam", "dockerHostId"), copy("Docker host", "Docker Host", "docker", None)),
    resource("DockerSwarmClusterOwner:SendOwnerAddedNotification", K::DockerSwarmClusterOwnerAdded, EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED, tables("DockerSwarmCluster", "DockerSwarmClusterOwnerUser", "DockerSwarmClusterOwnerTeam", "dockerSwarmClusterId"), copy("Docker Swarm cluster", "Docker Swarm Cluster", "docker-swarm", None)),
    resource("HostOwner:SendOwnerAddedNotification", K::HostOwnerAdded, EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED, tables("Host", "HostOwnerUser", "HostOwnerTeam", "hostId"), copy("host", "Host", "host", None)),
    resource("IncomingCallPolicyOwner:SendOwnerAddedNotification", K::IncomingCallPolicyOwnerAdded, EVENT_INCOMING_CALL_POLICY_OWNER_ADDED, tables("IncomingCallPolicy", "IncomingCallPolicyOwnerUser", "IncomingCallPolicyOwnerTeam", "incomingCallPolicyId"), copy("incoming call policy", "Incoming Call Policy", "on-call-duty/incoming-call-policies", Some("You are told when a call to this incoming call policy reaches nobody."))),
    resource("IoTFleetOwner:SendOwnerAddedNotification", K::IoTFleetOwnerAdded, EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED, tables("IoTFleet", "IoTFleetOwnerUser", "IoTFleetOwnerTeam", "iotFleetId"), copy("IoT fleet", "IoT Fleet", "iot", None)),
    resource("KubernetesClusterOwner:SendOwnerAddedNotification", K::KubernetesClusterOwnerAdded, EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED, tables("KubernetesCluster", "KubernetesClusterOwnerUser", "KubernetesClusterOwnerTeam", "kubernetesClusterId"), copy("Kubernetes cluster", "Kubernetes Cluster", "kubernetes", None)),
    resource("MessageQueueOwner:SendOwnerAddedNotification", K::MessageQueueOwnerAdded, EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED, tables("MessageQueue", "MessageQueueOwnerUser", "MessageQueueOwnerTeam", "messageQueueId"), copy("queue", "Queue", "queues", None)),
    resource("MonitorGroupOwner:SendOwnerAddedNotification", K::MonitorGroupOwnerAdded, EVENT_MONITOR_GROUP_OWNER_ADDED, tables("MonitorGroup", "MonitorGroupOwnerUser", "MonitorGroupOwnerTeam", "monitorGroupId"), copy("monitor group", "Monitor Group", "monitor-groups", None)),
    resource("NetworkDeviceOwner:SendOwnerAddedEmail", K::NetworkDeviceOwnerAdded, EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED, tables("NetworkDevice", "NetworkDeviceOwnerUser", "NetworkDeviceOwnerTeam", "networkDeviceId"), copy("network device", "Network Device", "network-devices", None)),
    resource("OnCallDutyPolicyOwner:SendOwnerAddedNotification", K::OnCallDutyPolicyOwnerAdded, EVENT_ON_CALL_POLICY_OWNER_ADDED, tables("OnCallDutyPolicy", "OnCallDutyPolicyOwnerUser", "OnCallDutyPolicyOwnerTeam", "onCallDutyPolicyId"), copy("on-call policy", "On-Call Policy", "on-call-duty/policies", Some("You are told when a page this on-call policy sends cannot reach someone the way they asked to be reached."))),
    resource("OnCallDutyPolicyScheduleOwner:SendOwnerAddedNotification", K::OnCallDutyPolicyScheduleOwnerAdded, EVENT_ON_CALL_SCHEDULE_OWNER_ADDED, tables("OnCallDutyPolicySchedule", "OnCallDutyPolicyScheduleOwnerUser", "OnCallDutyPolicyScheduleOwnerTeam", "onCallDutyPolicyScheduleId"), copy("on-call schedule", "On-Call Schedule", "on-call-duty/schedules", None)),
    resource("OpenStackCloudOwner:SendOwnerAddedNotification", K::OpenStackCloudOwnerAdded, EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED, tables("OpenStackCloud", "OpenStackCloudOwnerUser", "OpenStackCloudOwnerTeam", "openStackCloudId"), copy("OpenStack cloud", "OpenStack Cloud", "openstack", None)),
    resource("PodmanHostOwner:SendOwnerAddedNotification", K::PodmanHostOwnerAdded, EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED, tables("PodmanHost", "PodmanHostOwnerUser", "PodmanHostOwnerTeam", "podmanHostId"), copy("Podman host", "Podman Host", "podman", None)),
    resource("ProxmoxClusterOwner:SendOwnerAddedNotification", K::ProxmoxClusterOwnerAdded, EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED, tables("ProxmoxCluster", "ProxmoxClusterOwnerUser", "ProxmoxClusterOwnerTeam", "proxmoxClusterId"), copy("Proxmox cluster", "Proxmox Cluster", "proxmox", None)),
    resource("RumApplicationOwner:SendOwnerAddedNotification", K::RumApplicationOwnerAdded, EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED, tables("RumApplication", "RumApplicationOwnerUser", "RumApplicationOwnerTeam", "rumApplicationId"), copy("RUM application", "RUM Application", "rum", None)),
    resource("RunbookOwner:SendOwnerAddedNotification", K::RunbookOwnerAdded, EVENT_RUNBOOK_OWNER_ADDED, tables("Runbook", "RunbookOwnerUser", "RunbookOwnerTeam", "runbookId"), copy("runbook", "Runbook", "runbooks", None)),
    resource("RunnerOwner:SendOwnerAddedNotification", K::RunnerOwnerAdded, EVENT_RUNNER_OWNER_ADDED, tables("Runner", "RunnerOwnerUser", "RunnerOwnerTeam", "runnerId"), copy("Runner", "Runner", "runbooks/runners", None)),
    resource("ServerlessFunctionOwner:SendOwnerAddedNotification", K::ServerlessFunctionOwnerAdded, EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED, tables("ServerlessFunction", "ServerlessFunctionOwnerUser", "ServerlessFunctionOwnerTeam", "serverlessFunctionId"), copy("serverless function", "Serverless Function", "serverless", None)),
    resource("ServiceOwner:SendOwnerAddedNotification", K::ServiceOwnerAdded, EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED, tables("Service", "ServiceOwnerUser", "ServiceOwnerTeam", "serviceId"), copy("service", "Service", "service", None)),
    resource("StorageArrayOwner:SendOwnerAddedNotification", K::StorageArrayOwnerAdded, EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED, tables("StorageArray", "StorageArrayOwnerUser", "StorageArrayOwnerTeam", "storageArrayId"), copy("storage array", "Storage Array", "storage-arrays", None)),
    resource("VMwareVCenterOwner:SendOwnerAddedNotification", K::VMwareVCenterOwnerAdded, EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED, tables("VMwareVCenter", "VMwareVCenterOwnerUser", "VMwareVCenterOwnerTeam", "vmwareVCenterId"), copy("VMware vCenter", "VMware vCenter", "vmware", None)),
    resource("WorkflowOwner:SendOwnerAddedNotification", K::WorkflowOwnerAdded, EVENT_WORKFLOW_OWNER_ADDED, tables("Workflow", "WorkflowOwnerUser", "WorkflowOwnerTeam", "workflowId"), copy("workflow", "Workflow", "workflows", None)),
    resource("XcpNgPoolOwner:SendOwnerAddedNotification", K::XcpNgPoolOwnerAdded, EVENT_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED, tables("XcpNgPool", "XcpNgPoolOwnerUser", "XcpNgPoolOwnerTeam", "xcpNgPoolId"), copy("XCP-ng pool", "XCP-ng Pool", "xcp-ng", None)),
];

/// The owner-added job named `job_name`.
pub(crate) fn find_owner_added_spec_by_job(job_name: &str) -> Option<&'static OwnerAddedSpec> {
    OWNER_ADDED_SPECS
        .iter()
        .find(|spec| spec.job_name == job_name)
}

/// `getOwnerAddedSentence`: "You have been added as an owner of the {noun} {name}".
pub fn owner_added_sentence(noun: &str, name: &str) -> String {
    format!("You have been added as an owner of the {noun} {name}")
}

/// The email part of an owner-added notice.
enum ToldEmail {
    Simple(SafeHtml),
    Template {
        template: &'static str,
        vars: Map<String, Value>,
    },
}

/// What an owner is told: Node's `buildOwnerAddedMessages` and each job's own words.
struct Told {
    subject: String,
    email: ToldEmail,
    sms: String,
    call: String,
    push: OwnerPush,
    whatsapp: Option<UserWhatsAppPayload>,
}

/// `buildOwnerAddedMessages(added)`: the subject is the sentence, the SMS and the call say it,
/// and a generic push says the noun and name apart ("{noun}: {name}"), tagged with `push_tag`.
fn owner_added_messages(
    noun: &str,
    name: &str,
    link: &str,
    template: &'static str,
    vars: Map<String, Value>,
    push_title: String,
    push_tag: String,
) -> Told {
    let sentence = owner_added_sentence(noun, name);
    Told {
        subject: sentence.clone(),
        email: ToldEmail::Template { template, vars },
        sms: sms(&format!("{sentence}.")),
        call: call(&format!("{sentence}.")),
        push: OwnerPush::generic(
            push_title,
            format!(
                "You have been added as an owner of the {noun}: {name}. Click to view details."
            ),
            Some(link),
        )
        .with_tag(push_tag),
        whatsapp: None,
    }
}

pub(crate) fn put(vars: &mut Map<String, Value>, key: &str, value: impl Into<String>) {
    vars.insert(key.to_string(), Value::String(value.into()));
}

/// `EmailColorUtil.getTemplateVariables(name, color)`: `{name}Color` and `{name}TextColor`,
/// none when the colour is none or not one.
pub(crate) fn put_colors(vars: &mut Map<String, Value>, name: &str, color: Option<&str>) {
    for (key, value) in template_variables(name, color) {
        vars.insert(key, Value::String(value));
    }
}

/// `x.numberWithPrefix || (x.number ? "#" + x.number : "")`.
pub(crate) fn number_label(with_prefix: Option<&str>, number: Option<i32>) -> String {
    match with_prefix.filter(|label| !label.is_empty()) {
        Some(label) => label.to_string(),
        None => number
            .filter(|number| *number != 0)
            .map(|number| format!("#{number}"))
            .unwrap_or_default(),
    }
}

pub(crate) fn text(row: &sqlx::postgres::PgRow, column: &str) -> Option<String> {
    row.try_get::<Option<String>, _>(column).ok().flatten()
}

pub(crate) fn number(row: &sqlx::postgres::PgRow, column: &str) -> Option<i32> {
    row.try_get::<Option<i32>, _>(column).ok().flatten()
}

/// Reads one row of `sql` (bound to the record and its project);
/// [`sqlx::Error::RowNotFound`] when the record is gone.
async fn record_row(
    pool: &PgPool,
    sql: &str,
    record_id: Uuid,
    project_id: Uuid,
) -> Result<sqlx::postgres::PgRow, sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(record_id)
        .bind(project_id)
        .fetch_one(pool)
        .await
}

/// What `user_id` is told on being added as an owner of `record_id` (with `team_id` when by a
/// team).
///
/// # Errors
///
/// [`sqlx::Error::RowNotFound`] when the record is gone; any other when it cannot be read.
pub(crate) async fn owner_added_request(
    deps: &ExecutorDeps,
    spec: &OwnerAddedSpec,
    project_id: Uuid,
    record_id: Uuid,
    user_id: Uuid,
    team_id: Option<Uuid>,
) -> Result<SendUserNotificationRequest, sqlx::Error> {
    let pool = &deps.pool;
    let base_url = deps.public_base_url();
    let dashboard = format!("{base_url}/dashboard/{project_id}");
    let mut about = NotificationAbout {
        project_id: Some(project_id),
        user_id: Some(user_id),
        team_id,
        ..NotificationAbout::default()
    };
    let told = match spec.words {
        OwnerAddedWords::Resource { .. }
        | OwnerAddedWords::CloudResource
        | OwnerAddedWords::DataAsset
        | OwnerAddedWords::DataPipeline
        | OwnerAddedWords::DataStore => {
            told_for_resource_or_data(deps, spec, project_id, record_id, &dashboard).await?
        }
        OwnerAddedWords::AiAgent
        | OwnerAddedWords::Probe
        | OwnerAddedWords::StatusPage
        | OwnerAddedWords::Slo => {
            told_for_agent_probe_page_slo(pool, spec, project_id, record_id, &dashboard, &mut about)
                .await?
        }
        OwnerAddedWords::Incident | OwnerAddedWords::Alert => {
            told_for_incident_or_alert(pool, spec, project_id, record_id, &dashboard, &mut about)
                .await?
        }
        OwnerAddedWords::IncidentEpisode
        | OwnerAddedWords::AlertEpisode
        | OwnerAddedWords::ScheduledMaintenance
        | OwnerAddedWords::Monitor => {
            told_for_episode_maintenance_monitor(
                pool, spec, project_id, record_id, &dashboard, &mut about,
            )
            .await?
        }
    };
    let Told {
        subject,
        email,
        sms,
        call,
        push,
        whatsapp,
    } = told;
    let mut email_envelope = match email {
        ToldEmail::Simple(message) => EmailEnvelope::simple_message(&subject, &message),
        ToldEmail::Template { template, vars } => EmailEnvelope {
            subject,
            is_subject_literal: true,
            template_type: Some(template.to_string()),
            vars,
            body: None,
            language: None,
        },
    };
    push.carry_data_in(&mut email_envelope.vars);
    email_envelope.language = load_user_language(pool, user_id).await;
    Ok(SendUserNotificationRequest {
        project_id,
        user_id,
        event_type: spec.event_type.to_string(),
        channels: NotificationChannelsScope::All,
        email_envelope,
        sms_message: sms,
        call_message: call,
        push_title: push.title,
        push_body: push.body,
        push_url: push.url,
        whatsapp,
        telegram_html: None,
        workspace_markdown: None,
        about,
    })
}

async fn told_for_resource_or_data(
    deps: &ExecutorDeps,
    spec: &OwnerAddedSpec,
    project_id: Uuid,
    record_id: Uuid,
    dashboard: &str,
) -> Result<Told, sqlx::Error> {
    let pool = &deps.pool;
    let told = match spec.words {
        OwnerAddedWords::Resource {
            noun,
            title,
            path,
            ownership_note,
        } => {
            let sql = format!(
                r#"SELECT r."name"::text AS "name", r."description"::text AS "description",
                          p."name" AS "projectName"
                   FROM "{table}" r
                   LEFT JOIN "Project" p ON p."_id" = r."projectId"
                   WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
                table = spec.record_table
            );
            let row = record_row(pool, &sql, record_id, project_id).await?;
            let link = format!("{dashboard}/{path}/{record_id}");
            resource_told(&row, noun, title, &link, ownership_note)
        }
        OwnerAddedWords::CloudResource => {
            let row = record_row(
                pool,
                r#"SELECT r."name", r."description", r."cloudResourceKind"::text AS "kind",
                          p."name" AS "projectName"
                   FROM "CloudResource" r
                   LEFT JOIN "Project" p ON p."_id" = r."projectId"
                   WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
                record_id,
                project_id,
            )
            .await?;
            // `getCloudResourceKindNoun` and `getCloudResourceDashboardPath`.
            let is_resource = text(&row, "kind").as_deref() == Some("resource");
            let (title, path) = if is_resource {
                ("Cloud Resource", "cloud")
            } else {
                ("Cloud Environment", "app-platforms")
            };
            let noun = title.to_lowercase();
            let link = format!("{dashboard}/{path}/{record_id}");
            resource_told(&row, &noun, title, &link, None)
        }
        OwnerAddedWords::DataAsset => {
            let row = record_row(
                pool,
                r#"SELECT r."name", r."schemaName", r."description", r."dataStoreName",
                          p."name" AS "projectName"
                   FROM "DataAsset" r
                   LEFT JOIN "Project" p ON p."_id" = r."projectId"
                   WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
                record_id,
                project_id,
            )
            .await?;
            // `getDataTableName`.
            let name = text(&row, "name")
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "table".to_string());
            let table_name = match text(&row, "schemaName").filter(|schema| !schema.is_empty()) {
                Some(schema) => format!("{schema}.{name}"),
                None => name,
            };
            let link = format!("{dashboard}/data-observability/tables/{record_id}");
            let mut vars = Map::new();
            put(&mut vars, "tableName", table_name.as_str());
            put(
                &mut vars,
                "databaseName",
                text(&row, "dataStoreName").unwrap_or_default(),
            );
            put(&mut vars, "tableDescription", description_html(&row));
            put(
                &mut vars,
                "projectName",
                text(&row, "projectName").unwrap_or_default(),
            );
            put(&mut vars, "tableViewLink", link.as_str());
            owner_added_messages(
                "table",
                &table_name,
                &link,
                "DataAssetOwnerAdded.hbs",
                vars,
                "Added as Table Owner".to_string(),
                "data-asset-owner-added".to_string(),
            )
        }
        OwnerAddedWords::DataPipeline => {
            let row = record_row(
                pool,
                r#"SELECT r."jobName", r."jobNamespace", r."description", p."name" AS "projectName"
                   FROM "DataPipeline" r
                   LEFT JOIN "Project" p ON p."_id" = r."projectId"
                   WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
                record_id,
                project_id,
            )
            .await?;
            let namespace = text(&row, "jobNamespace").unwrap_or_default();
            // `getDataPipelineName`.
            let pipeline_name = text(&row, "jobName")
                .filter(|name| !name.is_empty())
                .or_else(|| Some(namespace.clone()).filter(|name| !name.is_empty()))
                .unwrap_or_else(|| "pipeline".to_string());
            let link = format!("{dashboard}/data-observability/pipelines/{record_id}");
            let mut vars = Map::new();
            put(&mut vars, "pipelineName", pipeline_name.as_str());
            put(&mut vars, "pipelineNamespace", namespace);
            put(&mut vars, "pipelineDescription", description_html(&row));
            put(
                &mut vars,
                "projectName",
                text(&row, "projectName").unwrap_or_default(),
            );
            put(&mut vars, "pipelineViewLink", link.as_str());
            owner_added_messages(
                "pipeline",
                &pipeline_name,
                &link,
                "DataPipelineOwnerAdded.hbs",
                vars,
                "Added as Pipeline Owner".to_string(),
                "data-pipeline-owner-added".to_string(),
            )
        }
        OwnerAddedWords::DataStore => {
            let row = record_row(
                pool,
                r#"SELECT r."name", r."description", p."name" AS "projectName"
                   FROM "DataStore" r
                   LEFT JOIN "Project" p ON p."_id" = r."projectId"
                   WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
                record_id,
                project_id,
            )
            .await?;
            let name = text(&row, "name")
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "data store".to_string());
            // `getDataStoreViewLink`: Data Observability's page when Data Security is off.
            let products =
                ServerProducts::from_env(deps.service.clone(), deps.env.as_ref(), &mut Vec::new());
            let path = if products
                .off_reason_of_server_work(ProductKey::DataSecurity)
                .await
                .is_some()
            {
                "data-observability/stores"
            } else {
                "data-security/stores"
            };
            let link = format!("{dashboard}/{path}/{record_id}");
            let mut vars = Map::new();
            put(&mut vars, "dataStoreName", name.as_str());
            put(&mut vars, "dataStoreDescription", description_html(&row));
            put(
                &mut vars,
                "projectName",
                text(&row, "projectName").unwrap_or_default(),
            );
            put(&mut vars, "dataStoreViewLink", link.as_str());
            owner_added_messages(
                "data store",
                &name,
                &link,
                "DataStoreOwnerAdded.hbs",
                vars,
                "Added as Data Store Owner".to_string(),
                "data-store-owner-added".to_string(),
            )
        }
        _ => return Err(sqlx::Error::RowNotFound),
    };
    Ok(told)
}

async fn told_for_agent_probe_page_slo(
    pool: &PgPool,
    spec: &OwnerAddedSpec,
    project_id: Uuid,
    record_id: Uuid,
    dashboard: &str,
    about: &mut NotificationAbout,
) -> Result<Told, sqlx::Error> {
    let told = match spec.words {
        OwnerAddedWords::AiAgent => {
            let row = record_row(
                pool,
                r#"SELECT r."name", r."description", p."name" AS "projectName"
                   FROM "AIAgent" r
                   LEFT JOIN "Project" p ON p."_id" = r."projectId"
                   WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
                record_id,
                project_id,
            )
            .await?;
            let name = text(&row, "name").unwrap_or_default();
            let link = format!("{dashboard}/code");
            let mut vars = Map::new();
            put(&mut vars, "aiAgentName", name.as_str());
            put(
                &mut vars,
                "aiAgentDescription",
                or_no_description(text(&row, "description")),
            );
            put(
                &mut vars,
                "projectName",
                text(&row, "projectName").unwrap_or_default(),
            );
            put(&mut vars, "viewAIAgentLink", link.as_str());
            let sentence = format!("You have been added as the owner of the AI agent: {name}.");
            Told {
                subject: format!("[AI Agent] Owner of {name}"),
                email: ToldEmail::Template {
                    template: "AIAgentOwnerAdded.hbs",
                    vars,
                },
                sms: sms(&sentence),
                call: call(&sentence),
                push: OwnerPush::generic(
                    "Added as AI Agent Owner",
                    format!("{sentence} Click to view details."),
                    Some(&link),
                )
                .with_tag("ai-agent-owner-added"),
                whatsapp: Some(build_whatsapp_payload(
                    WhatsAppTemplateId::AIAgentOwnerAddedNotification,
                    &[
                        ("ai_agent_name", name.clone()),
                        ("ai_agent_link", link.clone()),
                    ],
                )),
            }
        }
        OwnerAddedWords::Probe => {
            let row = record_row(
                pool,
                r#"SELECT r."name", r."description", p."name" AS "projectName"
                   FROM "Probe" r
                   LEFT JOIN "Project" p ON p."_id" = r."projectId"
                   WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
                record_id,
                project_id,
            )
            .await?;
            let name = text(&row, "name").unwrap_or_default();
            let link = format!("{dashboard}/monitors/settings/probes/{record_id}");
            let mut vars = Map::new();
            put(&mut vars, "probeName", name.as_str());
            put(
                &mut vars,
                "probeDescription",
                or_no_description(text(&row, "description")),
            );
            put(
                &mut vars,
                "projectName",
                text(&row, "projectName").unwrap_or_default(),
            );
            put(&mut vars, "viewProbeLink", link.as_str());
            let sentence = format!("You have been added as the owner of the probe: {name}.");
            Told {
                subject: format!("[Probe] Owner of {name}"),
                email: ToldEmail::Template {
                    template: "ProbeOwnerAdded.hbs",
                    vars,
                },
                sms: sms(&sentence),
                // Node's says it with two spaces before "Good bye".
                call: format!(
                    "This is a message from OneUptime. {sentence} To unsubscribe from this notification go to User Settings in OneUptime Dashboard.  Good bye."
                ),
                push: OwnerPush::generic(
                    "Added as Probe Owner",
                    format!("{sentence} Click to view details."),
                    Some(&link),
                )
                .with_tag("probe-owner-added"),
                whatsapp: Some(build_whatsapp_payload(
                    WhatsAppTemplateId::ProbeOwnerAddedNotification,
                    &[("probe_name", name.clone()), ("probe_link", link.clone())],
                )),
            }
        }
        OwnerAddedWords::StatusPage => {
            let row = record_row(
                pool,
                r#"SELECT r."name", r."description", p."name" AS "projectName"
                   FROM "StatusPage" r
                   LEFT JOIN "Project" p ON p."_id" = r."projectId"
                   WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
                record_id,
                project_id,
            )
            .await?;
            about.status_page_id = Some(record_id);
            let name = text(&row, "name").unwrap_or_default();
            let link = format!("{dashboard}/status-pages/{record_id}");
            let mut vars = Map::new();
            put(&mut vars, "statusPageName", name.as_str());
            put(
                &mut vars,
                "projectName",
                text(&row, "projectName").unwrap_or_default(),
            );
            put(&mut vars, "statusPageDescription", description_html(&row));
            put(&mut vars, "statusPageViewLink", link.as_str());
            Told {
                subject: "You have been added as the owner of the status page.".to_string(),
                email: ToldEmail::Template {
                    template: "StatusPageOwnerAdded.hbs",
                    vars,
                },
                sms: sms(&format!(
                    "You have been added as the owner of the status page. Status Page Name: {name}."
                )),
                // Node's says it with two spaces before "To unsubscribe".
                call: format!(
                    "This is a message from OneUptime. You have been added as the owner of the status page. Status Page {name}.  To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye."
                ),
                push: OwnerPush::generic(
                    "Added as Status Page Owner",
                    format!(
                        "You have been added as the owner of the status page: {name}. Click to view details."
                    ),
                    Some(&link),
                )
                .with_tag("status-page-owner-added"),
                whatsapp: Some(build_whatsapp_payload(
                    WhatsAppTemplateId::StatusPageOwnerAddedNotification,
                    &[
                        ("status_page_name", name.clone()),
                        ("status_page_link", link.clone()),
                    ],
                )),
            }
        }
        OwnerAddedWords::Slo => {
            let row = record_row(
                pool,
                r#"SELECT r."name", r."windowType", r."windowDays",
                          r."targetPercentage"::float8 AS "targetPercentage",
                          p."name" AS "projectName"
                   FROM "ServiceLevelObjective" r
                   LEFT JOIN "Project" p ON p."_id" = r."projectId"
                   WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
                record_id,
                project_id,
            )
            .await?;
            let slo_name = text(&row, "name")
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "SLO".to_string());
            let project_name = text(&row, "projectName")
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "OneUptime".to_string());
            let link = format!("{dashboard}/slos/{record_id}");
            let window = if text(&row, "windowType").as_deref() == Some("Calendar Month") {
                "the calendar month".to_string()
            } else {
                let days = number(&row, "windowDays")
                    .filter(|days| *days != 0)
                    .unwrap_or(30);
                format!("a rolling {days} days")
            };
            let target: Option<f64> = row
                .try_get::<Option<f64>, _>("targetPercentage")
                .ok()
                .flatten()
                .filter(|target| *target != 0.0);
            let objective = match target {
                Some(target) => format!("{target}% over {window}"),
                None => format!("measured over {window}"),
            };
            let subject =
                "You have been added as the owner of the service level objective.".to_string();
            let message = SafeHtml::new().text(&format!(
                "You have been added as the owner of the service level objective {slo_name} in the project {project_name}. Its objective is {objective}. You can view the SLO here: {link}"
            ));
            Told {
                subject,
                email: ToldEmail::Simple(message),
                sms: sms(&format!(
                    "You have been added as the owner of the service level objective - {slo_name}."
                )),
                call: call(&format!(
                    "You have been added as the owner of the service level objective {slo_name}."
                )),
                push: OwnerPush::generic(
                    "Added as SLO Owner",
                    format!(
                        "You have been added as the owner of the service level objective: {slo_name}. Click to view details."
                    ),
                    Some(&link),
                )
                .with_tag("slo-owner-added"),
                whatsapp: None,
            }
        }
        _ => return Err(sqlx::Error::RowNotFound),
    };
    Ok(told)
}

async fn told_for_incident_or_alert(
    pool: &PgPool,
    spec: &OwnerAddedSpec,
    project_id: Uuid,
    record_id: Uuid,
    dashboard: &str,
    about: &mut NotificationAbout,
) -> Result<Told, sqlx::Error> {
    let told = match spec.words {
        OwnerAddedWords::Incident => {
            let row = record_row(
                pool,
                r#"SELECT i."title", i."description", i."incidentNumber", i."incidentNumberWithPrefix",
                          p."name" AS "projectName",
                          st."name" AS "stateName", st."color" AS "stateColor",
                          sev."name" AS "sevName", sev."color" AS "sevColor"
                   FROM "Incident" i
                   LEFT JOIN "Project" p ON p."_id" = i."projectId"
                   LEFT JOIN "IncidentState" st ON st."_id" = i."currentIncidentStateId"
                   LEFT JOIN "IncidentSeverity" sev ON sev."_id" = i."incidentSeverityId"
                   WHERE i."_id" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL"#,
                record_id,
                project_id,
            )
            .await?;
            about.incident_id = Some(record_id);
            let title = text(&row, "title").unwrap_or_default();
            let with_prefix = text(&row, "incidentNumberWithPrefix");
            let raw_number = number(&row, "incidentNumber");
            let incident_number = number_label(with_prefix.as_deref(), raw_number);
            let identifier = record_identifier(with_prefix.as_deref(), raw_number, &title);
            let link = format!("{dashboard}/incidents/{record_id}");
            let mut vars = Map::new();
            put(&mut vars, "incidentTitle", title.as_str());
            put(&mut vars, "incidentNumber", incident_number.as_str());
            put(
                &mut vars,
                "projectName",
                text(&row, "projectName").unwrap_or_default(),
            );
            put(
                &mut vars,
                "currentState",
                text(&row, "stateName").unwrap_or_default(),
            );
            put_colors(
                &mut vars,
                "currentState",
                text(&row, "stateColor").as_deref(),
            );
            put(&mut vars, "incidentDescription", description_html(&row));
            put(
                &mut vars,
                "resourcesAffected",
                crate::affected_resources::text_for_incident(pool, project_id, record_id, "None")
                    .await,
            );
            put(
                &mut vars,
                "incidentSeverity",
                text(&row, "sevName").unwrap_or_default(),
            );
            put_colors(
                &mut vars,
                "incidentSeverity",
                text(&row, "sevColor").as_deref(),
            );
            put(&mut vars, "incidentViewLink", link.as_str());
            let sentence =
                format!("You have been added as the owner of the incident {identifier}.");
            Told {
                subject: format!(
                    "You have been added as the owner of Incident {incident_number} - {title}"
                ),
                email: ToldEmail::Template {
                    template: "IncidentOwnerAdded.hbs",
                    vars,
                },
                sms: sms(&sentence),
                // Node's says it with two spaces before "Good bye".
                call: format!(
                    "This is a message from OneUptime. {sentence} To unsubscribe from this notification go to User Settings in OneUptime Dashboard.  Good bye."
                ),
                push: OwnerPush::generic(
                    format!("Added as Incident {incident_number} Owner"),
                    format!("{sentence} Click to view details."),
                    Some(&link),
                )
                .with_tag("incident-owner-added"),
                whatsapp: Some(build_whatsapp_payload(
                    WhatsAppTemplateId::IncidentOwnerAddedNotification,
                    &[
                        ("incident_title", title.clone()),
                        (
                            "incident_number",
                            raw_number.map(|n| n.to_string()).unwrap_or_default(),
                        ),
                        ("incident_link", link.clone()),
                    ],
                )),
            }
        }
        OwnerAddedWords::Alert => {
            let row = record_row(
                pool,
                r#"SELECT a."title", a."description", a."alertNumber", a."alertNumberWithPrefix",
                          a."seriesLabels", p."name" AS "projectName",
                          st."name" AS "stateName", st."color" AS "stateColor",
                          sev."name" AS "sevName", sev."color" AS "sevColor"
                   FROM "Alert" a
                   LEFT JOIN "Project" p ON p."_id" = a."projectId"
                   LEFT JOIN "AlertState" st ON st."_id" = a."currentAlertStateId"
                   LEFT JOIN "AlertSeverity" sev ON sev."_id" = a."alertSeverityId"
                   WHERE a."_id" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL"#,
                record_id,
                project_id,
            )
            .await?;
            about.alert_id = Some(record_id);
            let title = text(&row, "title").unwrap_or_default();
            let with_prefix = text(&row, "alertNumberWithPrefix");
            let raw_number = number(&row, "alertNumber");
            let alert_number = number_label(with_prefix.as_deref(), raw_number);
            let identifier = record_identifier(with_prefix.as_deref(), raw_number, &title);
            let series: Option<Value> = row.try_get("seriesLabels").ok().flatten();
            let link = format!("{dashboard}/alerts/{record_id}");
            let mut vars = Map::new();
            put(&mut vars, "alertTitle", title.as_str());
            put(&mut vars, "alertNumber", alert_number.as_str());
            put(
                &mut vars,
                "projectName",
                text(&row, "projectName").unwrap_or_default(),
            );
            put(
                &mut vars,
                "currentState",
                text(&row, "stateName").unwrap_or_default(),
            );
            put_colors(
                &mut vars,
                "currentState",
                text(&row, "stateColor").as_deref(),
            );
            put(&mut vars, "alertDescription", description_html(&row));
            put(
                &mut vars,
                "resourcesAffected",
                crate::affected_resources::text_for_alert(
                    pool,
                    project_id,
                    record_id,
                    series.as_ref().and_then(Value::as_object),
                    "None",
                )
                .await,
            );
            put(
                &mut vars,
                "alertSeverity",
                text(&row, "sevName").unwrap_or_default(),
            );
            put_colors(
                &mut vars,
                "alertSeverity",
                text(&row, "sevColor").as_deref(),
            );
            put(&mut vars, "alertViewLink", link.as_str());
            let sentence = format!("You have been added as the owner of the alert {identifier}.");
            Told {
                subject: format!(
                    "You have been added as the owner of Alert {alert_number} - {title}"
                ),
                email: ToldEmail::Template {
                    template: "AlertOwnerAdded.hbs",
                    vars,
                },
                sms: sms(&sentence),
                call: call(&sentence),
                push: OwnerPush::generic(
                    "Added as Alert Owner",
                    format!("{sentence} Click to view details."),
                    Some(&link),
                )
                .with_tag("alert-owner-added"),
                whatsapp: Some(build_whatsapp_payload(
                    WhatsAppTemplateId::AlertOwnerAddedNotification,
                    &[
                        ("alert_title", title.clone()),
                        ("alert_link", link.clone()),
                        (
                            "alert_number",
                            raw_number.map(|n| n.to_string()).unwrap_or_default(),
                        ),
                    ],
                )),
            }
        }
        _ => return Err(sqlx::Error::RowNotFound),
    };
    Ok(told)
}

async fn told_for_episode_maintenance_monitor(
    pool: &PgPool,
    spec: &OwnerAddedSpec,
    project_id: Uuid,
    record_id: Uuid,
    dashboard: &str,
    about: &mut NotificationAbout,
) -> Result<Told, sqlx::Error> {
    let told = match spec.words {
        OwnerAddedWords::IncidentEpisode | OwnerAddedWords::AlertEpisode => {
            let is_incident = spec.words == OwnerAddedWords::IncidentEpisode;
            let (state_table, state_column, severity_table, severity_column) = if is_incident {
                (
                    "IncidentState",
                    "currentIncidentStateId",
                    "IncidentSeverity",
                    "incidentSeverityId",
                )
            } else {
                (
                    "AlertState",
                    "currentAlertStateId",
                    "AlertSeverity",
                    "alertSeverityId",
                )
            };
            let sql = format!(
                r#"SELECT e."title", e."description", e."episodeNumber", e."episodeNumberWithPrefix",
                          p."name" AS "projectName",
                          st."name" AS "stateName", st."color" AS "stateColor",
                          sev."name" AS "sevName", sev."color" AS "sevColor"
                   FROM "{table}" e
                   LEFT JOIN "Project" p ON p."_id" = e."projectId"
                   LEFT JOIN "{state_table}" st ON st."_id" = e."{state_column}"
                   LEFT JOIN "{severity_table}" sev ON sev."_id" = e."{severity_column}"
                   WHERE e."_id" = $1 AND e."projectId" = $2 AND e."deletedAt" IS NULL"#,
                table = spec.record_table
            );
            let row = record_row(pool, &sql, record_id, project_id).await?;
            let (kind_title, kind_noun, path, template, whatsapp_id) = if is_incident {
                about.incident_episode_id = Some(record_id);
                (
                    "Incident Episode",
                    "incident episode",
                    "incidents/episodes",
                    "IncidentEpisodeOwnerAdded.hbs",
                    WhatsAppTemplateId::IncidentEpisodeOwnerAddedNotification,
                )
            } else {
                about.alert_episode_id = Some(record_id);
                (
                    "Alert Episode",
                    "alert episode",
                    "alerts/episodes",
                    "AlertEpisodeOwnerAdded.hbs",
                    WhatsAppTemplateId::AlertEpisodeOwnerAddedNotification,
                )
            };
            let title = text(&row, "title").unwrap_or_default();
            let with_prefix = text(&row, "episodeNumberWithPrefix");
            let raw_number = number(&row, "episodeNumber");
            let episode_number = number_label(with_prefix.as_deref(), raw_number);
            let identifier = match raw_number {
                Some(_) => format!("{episode_number} ({title})"),
                None => title.clone(),
            };
            let link = format!("{dashboard}/{path}/{record_id}");
            let mut vars = Map::new();
            put(&mut vars, "episodeTitle", title.as_str());
            put(&mut vars, "episodeNumber", episode_number.as_str());
            put(
                &mut vars,
                "projectName",
                text(&row, "projectName").unwrap_or_default(),
            );
            put(
                &mut vars,
                "currentState",
                text(&row, "stateName").unwrap_or_default(),
            );
            put_colors(
                &mut vars,
                "currentState",
                text(&row, "stateColor").as_deref(),
            );
            put(&mut vars, "episodeDescription", description_html(&row));
            put(
                &mut vars,
                "episodeSeverity",
                text(&row, "sevName")
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| "Not Set".to_string()),
            );
            put_colors(
                &mut vars,
                "episodeSeverity",
                text(&row, "sevColor").as_deref(),
            );
            put(&mut vars, "episodeViewLink", link.as_str());
            let sentence =
                format!("You have been added as the owner of the {kind_noun} {identifier}.");
            let whatsapp_number = with_prefix
                .clone()
                .filter(|label| !label.is_empty())
                .or_else(|| raw_number.map(|n| n.to_string()))
                .unwrap_or_default();
            Told {
                subject: format!(
                    "You have been added as the owner of {kind_title} {episode_number} - {title}"
                ),
                email: ToldEmail::Template { template, vars },
                sms: sms(&sentence),
                call: call(&sentence),
                push: OwnerPush::generic(
                    format!("Added as {kind_title} {episode_number} Owner"),
                    format!("{sentence} Click to view details."),
                    Some(&link),
                )
                .with_tag(if is_incident {
                    "incident-episode-owner-added"
                } else {
                    "alert-episode-owner-added"
                }),
                whatsapp: Some(build_whatsapp_payload(
                    whatsapp_id,
                    &[
                        ("episode_title", title.clone()),
                        ("episode_link", link.clone()),
                        ("episode_number", whatsapp_number),
                    ],
                )),
            }
        }
        OwnerAddedWords::ScheduledMaintenance => {
            let row = record_row(
                pool,
                r#"SELECT sm."title", sm."description", sm."scheduledMaintenanceNumber",
                          sm."scheduledMaintenanceNumberWithPrefix", p."name" AS "projectName",
                          st."name" AS "stateName", st."color" AS "stateColor"
                   FROM "ScheduledMaintenance" sm
                   LEFT JOIN "Project" p ON p."_id" = sm."projectId"
                   LEFT JOIN "ScheduledMaintenanceState" st
                          ON st."_id" = sm."currentScheduledMaintenanceStateId"
                   WHERE sm."_id" = $1 AND sm."projectId" = $2 AND sm."deletedAt" IS NULL"#,
                record_id,
                project_id,
            )
            .await?;
            about.scheduled_maintenance_id = Some(record_id);
            let title = text(&row, "title").unwrap_or_default();
            let with_prefix = text(&row, "scheduledMaintenanceNumberWithPrefix");
            let raw_number = number(&row, "scheduledMaintenanceNumber");
            let event_number = number_label(with_prefix.as_deref(), raw_number);
            let identifier = match raw_number {
                Some(_) => format!("{event_number} ({title})"),
                None => title.clone(),
            };
            let link = format!("{dashboard}/scheduled-maintenance-events/{record_id}");
            let mut vars = Map::new();
            put(&mut vars, "scheduledMaintenanceTitle", title.as_str());
            put(
                &mut vars,
                "scheduledMaintenanceNumber",
                event_number.as_str(),
            );
            put(
                &mut vars,
                "projectName",
                text(&row, "projectName").unwrap_or_default(),
            );
            put(
                &mut vars,
                "currentState",
                text(&row, "stateName").unwrap_or_default(),
            );
            put_colors(
                &mut vars,
                "currentState",
                text(&row, "stateColor").as_deref(),
            );
            put(
                &mut vars,
                "scheduledMaintenanceDescription",
                description_html(&row),
            );
            put(&mut vars, "scheduledMaintenanceViewLink", link.as_str());
            let whatsapp_number = with_prefix
                .clone()
                .filter(|label| !label.is_empty())
                .or_else(|| raw_number.map(|n| n.to_string()))
                .unwrap_or_else(|| "N/A".to_string());
            Told {
                subject: format!(
                    "You have been added as the owner of Scheduled Maintenance {event_number} - {title}"
                ),
                email: ToldEmail::Template {
                    template: "ScheduledMaintenanceOwnerAdded.hbs",
                    vars,
                },
                sms: sms(&format!(
                    "You have been added as the owner of the maintenance event - {identifier}."
                )),
                call: call(&format!(
                    "You have been added as the owner of the maintenance event {identifier}. To view this event, go to OneUptime Dashboard."
                )),
                push: OwnerPush::generic(
                    format!("Added as Scheduled Maintenance {event_number} Owner"),
                    format!(
                        "You have been added as the owner of the maintenance event: {identifier}. Click to view details."
                    ),
                    Some(&link),
                )
                .with_tag("scheduled-maintenance-owner-added"),
                whatsapp: Some(build_whatsapp_payload(
                    WhatsAppTemplateId::ScheduledMaintenanceOwnerAddedNotification,
                    &[
                        ("event_title", title.clone()),
                        ("maintenance_link", link.clone()),
                        ("event_number", whatsapp_number),
                    ],
                )),
            }
        }
        OwnerAddedWords::Monitor => {
            let row = record_row(
                pool,
                r#"SELECT m."name", m."description", m."monitorType", m."monitorSteps",
                          p."name" AS "projectName",
                          ms."name" AS "statusName", ms."color" AS "statusColor"
                   FROM "Monitor" m
                   LEFT JOIN "Project" p ON p."_id" = m."projectId"
                   LEFT JOIN "MonitorStatus" ms ON ms."_id" = m."currentMonitorStatusId"
                   WHERE m."_id" = $1 AND m."projectId" = $2 AND m."deletedAt" IS NULL"#,
                record_id,
                project_id,
            )
            .await?;
            about.monitor_id = Some(record_id);
            let name = text(&row, "name").unwrap_or_default();
            let steps: Option<Value> = row.try_get("monitorSteps").ok().flatten();
            let destination =
                monitor_destination_info(text(&row, "monitorType").as_deref(), steps.as_ref());
            let link = format!("{dashboard}/monitors/{record_id}");
            let mut vars = Map::new();
            put(&mut vars, "monitorName", name.as_str());
            put(
                &mut vars,
                "projectName",
                text(&row, "projectName").unwrap_or_default(),
            );
            put(
                &mut vars,
                "currentStatus",
                text(&row, "statusName").unwrap_or_default(),
            );
            put_colors(
                &mut vars,
                "currentStatus",
                text(&row, "statusColor").as_deref(),
            );
            put(&mut vars, "monitorDescription", description_html(&row));
            put(&mut vars, "monitorViewLink", link.as_str());
            put(
                &mut vars,
                "monitorDestination",
                destination.monitor_destination,
            );
            put(&mut vars, "requestType", destination.request_type);
            put(&mut vars, "monitorType", destination.monitor_type);
            Told {
                subject: "You have been added as the owner of the monitor.".to_string(),
                email: ToldEmail::Template {
                    template: "MonitorOwnerAdded.hbs",
                    vars,
                },
                sms: sms(&format!(
                    "You have been added as the owner of the monitor - {name}."
                )),
                call: call(&format!("You have been added as the owner of the monitor {name}.")),
                push: OwnerPush::generic(
                    "Added as Monitor Owner",
                    format!(
                        "You have been added as the owner of the monitor: {name}. Click to view details."
                    ),
                    Some(&link),
                )
                .with_tag("monitor-owner-added"),
                whatsapp: Some(build_whatsapp_payload(
                    WhatsAppTemplateId::MonitorOwnerAddedNotification,
                    &[("monitor_name", name.clone()), ("monitor_link", link.clone())],
                )),
            }
        }
        _ => return Err(sqlx::Error::RowNotFound),
    };
    Ok(told)
}

/// `runResourceOwnerAddedJob`'s message of `row` (its name, description and project).
fn resource_told(
    row: &sqlx::postgres::PgRow,
    noun: &str,
    title: &str,
    link: &str,
    ownership_note: Option<&str>,
) -> Told {
    let name = text(row, "name")
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| noun.to_string());
    let mut vars = Map::new();
    put(&mut vars, "resourceType", title);
    put(&mut vars, "resourceNoun", noun);
    put(&mut vars, "resourceName", name.as_str());
    put(&mut vars, "resourceDescription", description_html(row));
    put(
        &mut vars,
        "projectName",
        text(row, "projectName").unwrap_or_default(),
    );
    put(&mut vars, "resourceViewLink", link);
    if let Some(note) = ownership_note {
        put(&mut vars, "ownershipNote", note);
    }
    owner_added_messages(
        noun,
        &name,
        link,
        "ResourceOwnerAdded.hbs",
        vars,
        format!("Added as {title} Owner"),
        owner_added_push_tag(noun),
    )
}

/// `Markdown.convertToHTML(record.description || "", Email)`.
fn description_html(row: &sqlx::postgres::PgRow) -> String {
    render_safe_markdown(&text(row, "description").unwrap_or_default())
}

/// `description || "No description provided"`.
fn or_no_description(description: Option<String>) -> String {
    description
        .filter(|description| !description.is_empty())
        .unwrap_or_else(|| "No description provided".to_string())
}

/// An incident or alert as its owner-added words name it: "#7 (Payments down)", its number
/// written with the project's prefix when it has one; its title alone when it has no number.
fn record_identifier(with_prefix: Option<&str>, number: Option<i32>, title: &str) -> String {
    match number {
        Some(number) => {
            let label = with_prefix
                .filter(|label| !label.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("#{number}"));
            format!("{label} ({title})")
        }
        None => title.to_string(),
    }
}

/// An owner row not yet told of.
struct NewOwnerRow {
    id: Uuid,
    project_id: Uuid,
    record_id: Uuid,
    table: &'static str,
    team_id: Option<Uuid>,
    user_id: Option<Uuid>,
}

async fn new_owner_rows(
    pool: &PgPool,
    spec: &OwnerAddedSpec,
) -> Result<Vec<NewOwnerRow>, HandlerError> {
    let mut rows = Vec::new();
    for (table, owner_column) in [
        (spec.owner_team_table, "teamId"),
        (spec.owner_user_table, "userId"),
    ] {
        let sql = format!(
            r#"SELECT "_id", "projectId", "{record}" AS "recordId", "{owner_column}" AS "ownerId"
               FROM "{table}"
               WHERE "deletedAt" IS NULL AND "isOwnerNotified" = FALSE
               ORDER BY "createdAt" ASC
               LIMIT $1"#,
            record = spec.record_column,
        );
        for row in sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(BATCH_LIMIT)
            .fetch_all(pool)
            .await
            .map_err(failed)?
        {
            let owner: Option<Uuid> = row.try_get("ownerId").ok().flatten();
            rows.push(NewOwnerRow {
                id: row.try_get("_id").map_err(failed)?,
                project_id: row.try_get("projectId").map_err(failed)?,
                record_id: row.try_get("recordId").map_err(failed)?,
                table,
                team_id: owner.filter(|_| owner_column == "teamId"),
                user_id: owner.filter(|_| owner_column == "userId"),
            });
        }
    }
    Ok(rows)
}

/// `TeamMemberService.getUsersInTeams([team])`: the team's members, each once.
async fn team_members(pool: &PgPool, team_id: Uuid) -> Result<Vec<Uuid>, sqlx::Error> {
    let members: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "userId" FROM "TeamMember"
           WHERE "teamId" = $1 AND "userId" IS NOT NULL AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC"#,
    )
    .bind(team_id)
    .fetch_all(pool)
    .await?;
    let mut seen = HashSet::new();
    Ok(members.into_iter().filter(|id| seen.insert(*id)).collect())
}

/// `TeamMemberService.filterUsersToProjectMembers`: who of `users` has joined the project.
async fn project_members(
    pool: &PgPool,
    project_id: Uuid,
    users: &[Uuid],
) -> Result<HashSet<Uuid>, sqlx::Error> {
    let members: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "userId" FROM "TeamMember"
           WHERE "projectId" = $1 AND "userId" = ANY($2)
             AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(users)
    .fetch_all(pool)
    .await?;
    Ok(members.into_iter().collect())
}

/// Whom each of a record's new owner rows is to tell (`planOwnersAdded`): its person, or the
/// members of its team, who have joined the project; each once, though named on several rows.
async fn people_to_tell(
    pool: &PgPool,
    project_id: Uuid,
    rows: &[NewOwnerRow],
) -> Result<Vec<Vec<Uuid>>, sqlx::Error> {
    let mut people_of_rows: Vec<Vec<Uuid>> = Vec::with_capacity(rows.len());
    for row in rows {
        people_of_rows.push(match (row.team_id, row.user_id) {
            (Some(team_id), _) => team_members(pool, team_id).await?,
            (None, Some(user_id)) => vec![user_id],
            (None, None) => Vec::new(),
        });
    }
    let everyone: Vec<Uuid> = people_of_rows.iter().flatten().copied().collect();
    let members = project_members(pool, project_id, &everyone).await?;
    let mut planned: HashSet<Uuid> = HashSet::new();
    for people in &mut people_of_rows {
        people.retain(|user_id| members.contains(user_id) && planned.insert(*user_id));
    }
    Ok(people_of_rows)
}

/// Tells `user_id` that they are an owner now, as `row` says, by all their methods, and waits for
/// none: whether it is left to the next run. Nobody is told of a record that is gone.
async fn tell_owner_added(
    deps: &ExecutorDeps,
    spec: &OwnerAddedSpec,
    notifications: &UserNotificationService,
    row: &NewOwnerRow,
    user_id: Uuid,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let pool = &deps.pool;
    if spec.ensures_setting {
        UserNotificationService::ensure_default_email_notification_setting(
            pool,
            row.project_id,
            user_id,
            spec.event_type,
        )
        .await?;
    }
    let request = owner_added_request(
        deps,
        spec,
        row.project_id,
        row.record_id,
        user_id,
        row.team_id,
    )
    .await;
    let request = match request {
        Err(sqlx::Error::RowNotFound) => return Ok(false),
        request => request?,
    };
    let params = DeliveryRowParams {
        project_id: row.project_id,
        kind: spec.kind.as_str(),
        resource_id: row.record_id,
        event_id: row.id,
        occurrence: 1,
        user_id,
        is_project_owner: false,
        writes_feed: false,
        now,
    };
    let being_told = start_telling_owner(pool, notifications, &params, &request).await;
    Ok(being_told.is_err_and(OwnerDeliveryOutcome::is_transport_failure))
}

/// Runs `spec`'s job: tells the people of the owner rows not yet told of, record by record.
pub(crate) async fn send_owner_added(
    deps: &ExecutorDeps,
    spec: &OwnerAddedSpec,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let pool = &deps.pool;
    let rows = new_owner_rows(pool, spec).await?;
    // The rows of each record, in the order its first row was read.
    let mut records: Vec<(Uuid, Vec<NewOwnerRow>)> = Vec::new();
    for row in rows {
        match records
            .iter_mut()
            .find(|(record, _)| *record == row.record_id)
        {
            Some((_, of_record)) => of_record.push(row),
            None => records.push((row.record_id, vec![row])),
        }
    }
    let notifications = UserNotificationService::from_executor_deps(deps);
    let mut processed = 0u64;
    for (record_id, rows) in records {
        if deadline.has_passed() {
            break;
        }
        let project_id = rows.first().map(|row| row.project_id).unwrap_or_default();
        let people_of_rows = match people_to_tell(pool, project_id, &rows).await {
            Ok(people_of_rows) => people_of_rows,
            Err(error) => {
                tracing::error!(
                    job = spec.job_name,
                    record_id = %record_id,
                    error = %error,
                    "the owners added could not be read; the next run tells them"
                );
                one_failed("records", &error);
                continue;
            }
        };
        for (row, people) in rows.iter().zip(people_of_rows) {
            processed = processed.saturating_add(1);
            let notifications = &notifications;
            let mut outcomes = stream::iter(people)
                .map(|user_id| tell_owner_added(deps, spec, notifications, row, user_id, now))
                .buffer_unordered(OWNERS_TOLD_AT_ONCE);
            let mut is_told_later = false;
            while let Some(outcome) = outcomes.next().await {
                is_told_later |= outcome.unwrap_or_else(|error| {
                    tracing::error!(
                        job = spec.job_name,
                        record_id = %record_id,
                        error = %error,
                        "an owner added could not be told, as the database failed; the next run tells them"
                    ); one_failed("owners", &error);
                    true
                });
            }
            if !is_told_later {
                mark_bool_column_true(pool, row.table, "isOwnerNotified", row.id, now).await?;
            }
        }
    }
    Ok(processed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notices_on_their_way;
    use crate::test_helpers::{capture_mail_service, seed_row, test_deps};
    use chrono::Duration as ChronoDuration;
    use ou_config::EnvSource;
    use serde_json::json;
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn records_are_named_by_number_and_title() {
        assert_eq!(
            record_identifier(Some("INC-7"), Some(7), "DB down"),
            "INC-7 (DB down)"
        );
        assert_eq!(record_identifier(None, Some(7), "DB down"), "#7 (DB down)");
        assert_eq!(record_identifier(None, None, "DB down"), "DB down");
        assert_eq!(number_label(None, Some(3)), "#3");
        assert_eq!(number_label(Some(""), None), "");
        assert_eq!(or_no_description(None), "No description provided");
        assert_eq!(or_no_description(Some("Custom".to_string())), "Custom");
    }

    #[test]
    fn every_job_is_listed_once_with_tables_the_schema_has() {
        let mut names = HashSet::new();
        for spec in OWNER_ADDED_SPECS {
            assert!(
                names.insert(spec.job_name),
                "{} is listed once",
                spec.job_name
            );
            for table in [
                spec.record_table,
                spec.owner_user_table,
                spec.owner_team_table,
            ] {
                assert!(
                    ou_db_pg::find_table(table).is_some(),
                    "{table} is in the schema"
                );
            }
            let owners = ou_db_pg::find_table(spec.owner_user_table);
            assert!(
                owners.is_some_and(|t| ou_db_pg::find_column(t, spec.record_column).is_some()),
                "{} names its record by {}",
                spec.owner_user_table,
                spec.record_column
            );
        }
    }

    #[tokio::test]
    async fn live_owner_added_requests_for_every_words_variant_and_send_owner_added(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let now = Utc::now();

        let proj_id = Uuid::parse_str(
            &seed_row(&pool, "", "Project", json!({ "name": "OwnerAddedProj" })).await?,
        )?;
        let pid_str = proj_id.to_string();
        let user_id = Uuid::parse_str(
            &seed_row(
                &pool,
                "",
                "User",
                json!({ "email": "oa@example.com", "name": "OA User" }),
            )
            .await?,
        )?;
        let non_member_id = Uuid::parse_str(
            &seed_row(
                &pool,
                "",
                "User",
                json!({ "email": "outsider@example.com", "name": "Outsider" }),
            )
            .await?,
        )?;
        let team_id = Uuid::parse_str(
            &seed_row(&pool, &pid_str, "Team", json!({ "name": "Platform" })).await?,
        )?;
        seed_row(
            &pool,
            &pid_str,
            "TeamMember",
            json!({ "teamId": team_id, "userId": user_id, "hasAcceptedInvitation": true }),
        )
        .await?;
        seed_row(
            &pool,
            &pid_str,
            "UserEmail",
            json!({ "userId": user_id, "email": "oa@example.com", "verificationCode": "1", "isVerified": true }),
        )
        .await?;

        let (mail_svc, sent_emails) = capture_mail_service(&pool, false);
        let deps = test_deps(pool.clone()).with_mail_service(mail_svc);

        // 1. Resource with ownership_note (OnCallDutyPolicy)
        let ocp_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "OnCallDutyPolicy",
                json!({ "name": "Primary On-Call", "description": "24/7 rotation" }),
            )
            .await?,
        )?;
        let ocp_spec =
            find_owner_added_spec_by_job("OnCallDutyPolicyOwner:SendOwnerAddedNotification")
                .ok_or("ocp spec missing")?;
        let ocp_req = owner_added_request(&deps, ocp_spec, proj_id, ocp_id, user_id, None).await?;
        assert!(ocp_req.email_envelope.vars.contains_key("ownershipNote"));
        assert!(matches!(
            owner_added_request(&deps, ocp_spec, proj_id, Uuid::new_v4(), user_id, None).await,
            Err(sqlx::Error::RowNotFound)
        ));

        // 2. CloudResource: both "resource" and "environment" kinds
        let cr_res_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "CloudResource",
                json!({
                    "name": "prod-vpc",
                    "cloudResourceKind": "resource",
                    "resourceIdentifier": "arn:aws:ec2:us-east-1:1:vpc/1"
                }),
            )
            .await?,
        )?;
        let cr_env_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "CloudResource",
                json!({
                    "name": "staging-env",
                    "cloudResourceKind": "environment",
                    "resourceIdentifier": "env-staging-1"
                }),
            )
            .await?,
        )?;
        let cr_spec = find_owner_added_spec_by_job("CloudResourceOwner:SendOwnerAddedNotification")
            .ok_or("cr spec missing")?;
        for (id, kind) in [
            (cr_res_id, "cloud resource"),
            (cr_env_id, "cloud environment"),
        ] {
            let request = owner_added_request(&deps, cr_spec, proj_id, id, user_id, None).await?;
            assert!(request.email_envelope.subject.contains(kind));
        }

        // 3. DataStore (DataSecurity on & off) + DataAsset (with schemaName & without) + DataPipeline (jobName & namespace fallback)
        let ds_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "DataStore",
                json!({
                    "name": "Warehouse",
                    "storeKey": "warehouse-1",
                    "kind": "Postgres",
                    "environment": "Production",
                    "exposure": "Internal",
                    "sensitivity": "Confidential"
                }),
            )
            .await?,
        )?;
        let ds_spec = find_owner_added_spec_by_job("DataStoreOwner:SendOwnerAddedNotification")
            .ok_or("ds spec missing")?;
        let ds_req_on = owner_added_request(&deps, ds_spec, proj_id, ds_id, user_id, None).await?;
        assert!(ds_req_on.email_envelope.vars["dataStoreViewLink"]
            .as_str()
            .is_some_and(|s| s.contains("data-security/stores")));

        let mut env_off = EnvSource::new();
        env_off.set("SERVER_PRODUCTS", "monitors");
        let mut deps_off = deps.clone();
        deps_off.env = Arc::new(env_off);
        let ds_req_off =
            owner_added_request(&deps_off, ds_spec, proj_id, ds_id, user_id, None).await?;
        assert!(ds_req_off.email_envelope.vars["dataStoreViewLink"]
            .as_str()
            .is_some_and(|s| s.contains("data-observability/stores")));

        let da_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "DataAsset",
                json!({
                    "name": "orders",
                    "schemaName": "analytics",
                    "dataStoreName": "Warehouse",
                    "dataStoreId": ds_id,
                    "assetKey": "analytics.orders",
                    "assetKind": "Table"
                }),
            )
            .await?,
        )?;
        let da_spec = find_owner_added_spec_by_job("DataAssetOwner:SendOwnerAddedNotification")
            .ok_or("da spec missing")?;
        let da_req = owner_added_request(&deps, da_spec, proj_id, da_id, user_id, None).await?;
        assert!(da_req.email_envelope.subject.contains("analytics.orders"));

        let dp_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "DataPipeline",
                json!({
                    "jobName": "",
                    "jobNamespace": "etl.nightly",
                    "pipelineKey": "etl.nightly"
                }),
            )
            .await?,
        )?;
        let dp_spec = find_owner_added_spec_by_job("DataPipelineOwner:SendOwnerAddedNotification")
            .ok_or("dp spec missing")?;
        let dp_req = owner_added_request(&deps, dp_spec, proj_id, dp_id, user_id, None).await?;
        assert!(dp_req.email_envelope.subject.contains("etl.nightly"));

        // 4. SLO (Calendar Month & rolling)
        let slo_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "ServiceLevelObjective",
                json!({
                    "name": "API <EU> Availability",
                    "windowType": "Calendar Month",
                    "windowDays": 30,
                    "targetPercentage": 99.9,
                    "atRiskThresholdPercentage": 20,
                    "sliType": "MonitorAvailability",
                    "sloStatus": "Healthy",
                    "multiMonitorMode": "All"
                }),
            )
            .await?,
        )?;
        let slo_spec = find_owner_added_spec_by_job("SloOwners:SendOwnerAddedNotification")
            .ok_or("slo spec missing")?;
        let slo_req = owner_added_request(&deps, slo_spec, proj_id, slo_id, user_id, None).await?;
        let message = slo_req.email_envelope.vars["message"].to_string();
        assert!(message.contains("calendar month"), "{message}");
        assert!(message.contains("API &lt;EU&gt; Availability"), "{message}");

        // 5. Alert, IncidentEpisode, AlertEpisode, ScheduledMaintenance, Monitor
        let inc_sev = seed_row(
            &pool,
            &pid_str,
            "IncidentSeverity",
            json!({ "name": "Sev1", "color": "#dc2626", "order": 1 }),
        )
        .await?;
        let inc_state = seed_row(
            &pool,
            &pid_str,
            "IncidentState",
            json!({ "name": "Open", "color": "#f59e0b", "order": 1 }),
        )
        .await?;
        let alrt_sev = seed_row(
            &pool,
            &pid_str,
            "AlertSeverity",
            json!({ "name": "High", "color": "#dc2626", "order": 1 }),
        )
        .await?;
        let alrt_state = seed_row(
            &pool,
            &pid_str,
            "AlertState",
            json!({ "name": "Firing", "color": "#f59e0b", "order": 1 }),
        )
        .await?;
        let sm_state = seed_row(
            &pool,
            &pid_str,
            "ScheduledMaintenanceState",
            json!({ "name": "Scheduled", "color": "#2563eb", "order": 1 }),
        )
        .await?;
        let mon_status = seed_row(
            &pool,
            &pid_str,
            "MonitorStatus",
            json!({ "name": "Operational", "color": "#10b981", "priority": 1 }),
        )
        .await?;

        let alert_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "Alert",
                json!({
                    "title": "Queue Lag",
                    "alertNumber": 8,
                    "alertNumberWithPrefix": "ALT-8",
                    "alertSeverityId": alrt_sev,
                    "currentAlertStateId": alrt_state
                }),
            )
            .await?,
        )?;
        let inc_ep_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "IncidentEpisode",
                json!({
                    "title": "Payments Outage",
                    "episodeNumber": 2,
                    "episodeNumberWithPrefix": "IE-2",
                    "incidentSeverityId": inc_sev,
                    "currentIncidentStateId": inc_state
                }),
            )
            .await?,
        )?;
        let alrt_ep_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "AlertEpisode",
                json!({
                    "title": "Cluster Alerts",
                    "episodeNumber": 4,
                    "alertSeverityId": alrt_sev,
                    "currentAlertStateId": alrt_state
                }),
            )
            .await?,
        )?;
        let sm_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "ScheduledMaintenance",
                json!({
                    "title": "DB Maintenance",
                    "scheduledMaintenanceNumber": 11,
                    "startsAt": now + ChronoDuration::hours(1),
                    "endsAt": now + ChronoDuration::hours(2),
                    "currentScheduledMaintenanceStateId": sm_state
                }),
            )
            .await?,
        )?;
        let mon_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "Monitor",
                json!({
                    "name": "API Health",
                    "monitorType": "API",
                    "currentMonitorStatusId": mon_status
                }),
            )
            .await?,
        )?;

        let ai_agent_id = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "AIAgent",
                json!({
                    "name": "FixBot",
                    "description": "Automated code fixes",
                    "key": "k-agent-1",
                    "aiAgentVersion": "1.0.0"
                }),
            )
            .await?,
        )?;

        for (job, rid, expected_tpl) in [
            (
                "AlertOwner:SendOwnerAddedEmail",
                alert_id,
                "AlertOwnerAdded.hbs",
            ),
            (
                "IncidentEpisodeOwner:SendOwnerAddedEmail",
                inc_ep_id,
                "IncidentEpisodeOwnerAdded.hbs",
            ),
            (
                "AlertEpisodeOwner:SendOwnerAddedEmail",
                alrt_ep_id,
                "AlertEpisodeOwnerAdded.hbs",
            ),
            (
                "ScheduledMaintenanceOwner:SendOwnerAddedEmail",
                sm_id,
                "ScheduledMaintenanceOwnerAdded.hbs",
            ),
            (
                "MonitorOwner:SendOwnerAddedEmail",
                mon_id,
                "MonitorOwnerAdded.hbs",
            ),
            (
                "AIAgentOwner:SendOwnerAddedEmail",
                ai_agent_id,
                "AIAgentOwnerAdded.hbs",
            ),
        ] {
            let sp = find_owner_added_spec_by_job(job).ok_or(format!("missing spec {job}"))?;
            let req = owner_added_request(&deps, sp, proj_id, rid, user_id, None).await?;
            assert_eq!(
                req.email_envelope.template_type.as_deref(),
                Some(expected_tpl)
            );
        }

        // 6. send_owner_added: team + duplicate user row + non-member row (ensures_setting = true on OnCallDutyPolicy)
        seed_row(
            &pool,
            &pid_str,
            "OnCallDutyPolicyOwnerTeam",
            json!({ "onCallDutyPolicyId": ocp_id, "teamId": team_id, "isOwnerNotified": false }),
        )
        .await?;
        seed_row(
            &pool,
            &pid_str,
            "OnCallDutyPolicyOwnerUser",
            json!({ "onCallDutyPolicyId": ocp_id, "userId": user_id, "isOwnerNotified": false }),
        )
        .await?;
        seed_row(
            &pool,
            &pid_str,
            "OnCallDutyPolicyOwnerUser",
            json!({ "onCallDutyPolicyId": ocp_id, "userId": non_member_id, "isOwnerNotified": false }),
        )
        .await?;

        // An owner row whose record is gone tells nobody and is marked.
        let gone_ocp = Uuid::parse_str(
            &seed_row(
                &pool,
                &pid_str,
                "OnCallDutyPolicy",
                json!({ "name": "Deleted Policy", "deletedAt": now }),
            )
            .await?,
        )?;
        seed_row(
            &pool,
            &pid_str,
            "OnCallDutyPolicyOwnerUser",
            json!({ "onCallDutyPolicyId": gone_ocp, "userId": user_id, "isOwnerNotified": false }),
        )
        .await?;

        let expired = JobDeadline::none();
        expired.end(crate::execution::DeadlineReason::Timeout("expired".into()));
        assert_eq!(send_owner_added(&deps, ocp_spec, &expired, now).await?, 0);

        let deadline = JobDeadline::with_timeout(Duration::from_secs(30));
        let processed = send_owner_added(&deps, ocp_spec, &deadline, now).await?;
        assert_eq!(processed, 4);
        notices_on_their_way::finish().await;
        // user_id was in both team + user rows -> emailed exactly ONCE! non_member_id & gone_ocp skipped!
        let sent = sent_emails.lock().await;
        assert_eq!(sent.len(), 1);
        // The link under the email opens the tab that holds the switch of its event.
        let preferences = "/user-settings/notification-settings?tab&#x3D;on-call";
        assert!(sent[0].2.contains(preferences), "{}", sent[0].2);

        Ok(())
    }

    /// While the database fails for one read, nobody is marked as told; the next run tells
    /// everybody, each once (#17598).
    #[tokio::test]
    async fn an_owner_is_told_by_the_next_run_when_one_read_fails(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project = seed_row(&pool, "", "Project", json!({ "name": "Acme" })).await?;
        let mut teams = Vec::new();
        let mut people = Vec::new();
        for name in ["ana", "ben"] {
            let email = format!("{name}@example.com");
            let user = seed_row(&pool, "", "User", json!({ "name": name, "email": email })).await?;
            let team = seed_row(&pool, &project, "Team", json!({ "name": name })).await?;
            for (table, row) in [
                (
                    "TeamMember",
                    json!({ "teamId": team, "userId": user, "hasAcceptedInvitation": true }),
                ),
                (
                    "UserEmail",
                    json!({ "userId": user, "email": email, "verificationCode": "1", "isVerified": true }),
                ),
            ] {
                seed_row(&pool, &project, table, row).await?;
            }
            teams.push(team);
            people.push(user);
        }
        let (mail, sent) = capture_mail_service(&pool, false);
        let deps = test_deps(pool.clone()).with_mail_service(mail);
        let job = "OnCallDutyPolicyOwner:SendOwnerAddedNotification";
        let spec = find_owner_added_spec_by_job(job).ok_or("the job")?;
        let deadline = JobDeadline::with_timeout(Duration::from_secs(60));
        let run = || async {
            let ran = send_owner_added(&deps, spec, &deadline, Utc::now()).await;
            notices_on_their_way::finish().await;
            ran
        };

        for (what, fails, works, told_meanwhile) in [
            (
                "their notification setting",
                r#"ALTER TABLE "UserNotificationSetting" ADD CONSTRAINT "full" CHECK (FALSE) NOT VALID"#,
                r#"ALTER TABLE "UserNotificationSetting" DROP CONSTRAINT "full""#,
                &[][..],
            ),
            (
                "the members of the team",
                r#"ALTER TABLE "TeamMember" RENAME COLUMN "teamId" TO "notReadable""#,
                r#"ALTER TABLE "TeamMember" RENAME COLUMN "notReadable" TO "teamId""#,
                &["ben@example.com"][..],
            ),
            (
                "the record",
                r#"ALTER TABLE "OnCallDutyPolicy" RENAME COLUMN "description" TO "notReadable""#,
                r#"ALTER TABLE "OnCallDutyPolicy" RENAME COLUMN "notReadable" TO "description""#,
                &[][..],
            ),
        ] {
            // Ana's team owns one policy, Ben another.
            for (table, owner) in [
                ("OnCallDutyPolicyOwnerTeam", json!({ "teamId": teams[0] })),
                ("OnCallDutyPolicyOwnerUser", json!({ "userId": people[1] })),
            ] {
                let policy =
                    seed_row(&pool, &project, "OnCallDutyPolicy", json!({ "name": what })).await?;
                let mut row = json!({ "onCallDutyPolicyId": policy, "isOwnerNotified": false });
                if let (Some(row), Some(owner)) = (row.as_object_mut(), owner.as_object()) {
                    row.extend(owner.clone());
                }
                seed_row(&pool, &project, table, row).await?;
            }
            let told = || async {
                let mut told: Vec<String> = std::mem::take(&mut *sent.lock().await)
                    .into_iter()
                    .map(|(to, _, _)| to)
                    .collect();
                told.sort();
                told
            };

            sqlx::query(fails).execute(&pool).await?;
            run().await?;
            sqlx::query(works).execute(&pool).await?;
            assert_eq!(told().await, told_meanwhile, "{what} could not be read");

            run().await?;
            let mut everybody = told().await;
            everybody.extend(told_meanwhile.iter().map(ToString::to_string));
            everybody.sort();
            assert_eq!(everybody, ["ana@example.com", "ben@example.com"], "{what}");
            // Once.
            run().await?;
            assert!(told().await.is_empty(), "{what}");
        }
        Ok(())
    }

    #[test]
    fn owner_added_specs_account_for_every_owner_resource_in_schema() {
        // Owner-table resources that intentionally do not send owner-added emails.
        const RESOURCES_WITHOUT_OWNER_ADDED_EMAIL: &[&str] = &[
            "IncidentTemplate",
            "NetworkSite",
            "ScheduledMaintenanceTemplate",
            "Team",
        ];

        let listed: std::collections::BTreeSet<&str> = OWNER_ADDED_SPECS
            .iter()
            .map(|spec| spec.record_table)
            .collect();
        let exempt: std::collections::BTreeSet<&str> = RESOURCES_WITHOUT_OWNER_ADDED_EMAIL
            .iter()
            .copied()
            .collect();
        assert_eq!(
            listed.len(),
            OWNER_ADDED_SPECS.len(),
            "duplicate record_table in OWNER_ADDED_SPECS"
        );
        assert!(
            listed.is_disjoint(&exempt),
            "resource appears in both OWNER_ADDED_SPECS and RESOURCES_WITHOUT_OWNER_ADDED_EMAIL"
        );

        let schema_owner_resources: std::collections::BTreeSet<&str> =
            ou_db_pg::OwnerTableRegistry::ALL
                .iter()
                .map(|entry| entry.table_name)
                .collect();
        let covered: std::collections::BTreeSet<&str> = listed.union(&exempt).copied().collect();
        assert_eq!(
            covered, schema_owner_resources,
            "OWNER_ADDED_SPECS is out of step with OwnerTableRegistry::ALL"
        );
    }
}
