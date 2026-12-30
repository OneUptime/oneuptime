//! WRITING DOWN WHO IS TO BE TOLD (Node's `Common/Server/Utils/OpenStack/OpenStackProjectNotices.ts`).
//!
//! Where a monitor opens an incident on a part of an OpenStack cloud, and where a maintenance event
//! on its hosts or zones is made. What this writes is what `OpenStack:SendProjectNotices` sends:
//! the opening goes on, one failing here takes nothing with it, and what a project holds on the
//! part is kept as it stood when the part failed.
//!
//! Who is told is read through [`decide_notices`] and nothing else, the same as a preview does:
//! a notice tells one address, only once an operator has seen it, and a project the inventory no
//! longer holds is told nothing.
//!
//! - An incident's notices are decided before the incident exists ([`prepare_for_incident`]) and
//!   handed over with its create. The incident is written with what its projects are owed
//!   ([`IncidentNoticeHooks`]), and a job writes that down, or decides what could not be decided
//!   before.
//! - A maintenance event is written with the same debt ([`MaintenanceNoticeHooks`]), and a job
//!   decides who is told of it.
//!
//! Both jobs run again until it is written down (`ou_workers::owed_notices`).

use crate::openstack_reach::{alert_context_full, maintenance_reach, AlertContext, FoundPart};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CreateBy, DbError, HookContext, HookRegistryError, InteractionProps, ModelHooks, OnCreate,
    PgHookRegistry, PgRow, PgService,
};
use ou_model_hooks::feed::{
    create_feed_item_once, try_create_feed_item_once, FeedItem, SCHEDULED_MAINTENANCE_FEED,
};
use ou_model_hooks::note_entries::INDIGO_500;
use ou_model_hooks::openstack_notice_deliveries::{
    record_if_new, record_prepared_for_incident, DeliveryToRecord, SUBSCRIBER_NOTIFICATION_SENT,
};
use ou_openstack::alert_context::{
    is_monitor_of_disabled_workers, maintenance_reach_feed_markdown, metric_names_of_monitor,
};
use ou_openstack::blast_radius::BlastRadius;
use ou_openstack::maintenance_part::{
    read_maintenance_parts, MaintenancePart, MaintenancePartKind,
};
use ou_openstack::project_notice::{
    decide_notices, describe_decision, notice_facts, notice_part_key, projects_to_decide_for,
    FactsOf, NoticeDecision, NoticeEvent, NoticePart, NoticeRecipient,
};
use ou_workers::catalog::{DomainExecutorRegistry, JobDomain};
use ou_workers::cron::HandlerError;
use ou_workers::executors::support::failed;
use ou_workers::owed_notices::{register_notice, Notice, Telling};
use ou_workers::ExecutorDeps;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

/// How many of a cloud's notices are read (`LIMIT_PER_PROJECT`).
const NOTICES_READ: u32 = 10_000;

/// The columns a notice is read by (`readNotices`).
const NOTICE_COLUMNS: [&str; 8] = [
    "_id",
    "openStackProjectId",
    "email",
    "webhookUrl",
    "statusPageId",
    "isEnabled",
    "previewedRecipient",
    "previewSeenAt",
];

/// `toOpenStackNoticeRecipient`: a notice as the service reads it, its webhook's address and
/// what its preview showed decrypted.
pub fn recipient_of(row: &PgRow) -> NoticeRecipient {
    let text = |column: &str| {
        row.get(column)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    NoticeRecipient {
        id: text("_id").unwrap_or_default(),
        open_stack_project_id: text("openStackProjectId").unwrap_or_default(),
        email: text("email"),
        webhook_url: text("webhookUrl"),
        status_page_id: text("statusPageId"),
        is_enabled: row.get("isEnabled").and_then(Value::as_bool),
        previewed_recipient: text("previewedRecipient"),
        preview_seen_at: text("previewSeenAt"),
    }
}

/// `readNotices`: every notice of a cloud, on or off.
pub async fn read_notices(
    service: &PgService,
    project_id: Uuid,
    cloud_id: Uuid,
) -> Result<Vec<NoticeRecipient>, DbError> {
    let table = find_table("OpenStackProjectNotice")
        .ok_or_else(|| DbError::NotFound("OpenStackProjectNotice".to_string()))?;
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    query.insert("openStackCloudId".to_string(), json!(cloud_id.to_string()));
    let select: Map<String, Value> = NOTICE_COLUMNS
        .iter()
        .map(|column| ((*column).to_string(), json!(true)))
        .collect();
    // Node's read order when none is asked (`getReadSort`): the newest first.
    let mut sort = Map::new();
    sort.insert("createdAt".to_string(), json!("DESC"));
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            Some(&sort),
            0,
            NOTICES_READ,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found.rows.iter().map(recipient_of).collect())
}

/// `readExistingProjects`: which of these projects the inventory holds now.
pub async fn existing_projects(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    ids: &[String],
) -> Result<HashSet<String>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let rows: Vec<String> = sqlx::query_scalar(
        r#"SELECT "externalId" FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2
             AND "kind" = 'Project' AND "externalId" = ANY($3::text[]) AND "deletedAt" IS NULL
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(cloud_id)
    .bind(ids)
    .bind(i64::try_from(ids.len()).unwrap_or(i64::MAX))
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().collect())
}

/// `decide`: the one answer, as a preview, a page and a send all read it: who of a part's projects
/// is told, of the cloud's notices.
pub async fn decide(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    radius: Option<&BlastRadius>,
    owner_project_id: Option<&str>,
) -> Result<NoticeDecision, String> {
    let notices = read_notices(service, project_id, cloud_id)
        .await
        .map_err(|error| error.to_string())?;
    let waiting: HashSet<&str> = notices
        .iter()
        .map(|notice| notice.open_stack_project_id.as_str())
        .collect();
    // Asked only of the projects a recipient is waiting on.
    let asked: Vec<String> = projects_to_decide_for(radius, owner_project_id)
        .into_iter()
        .map(|project| project.project_id)
        .filter(|id| waiting.contains(id.as_str()))
        .collect();
    let existing = existing_projects(pool, project_id, cloud_id, &asked)
        .await
        .map_err(|error| error.to_string())?;
    Ok(decide_notices(
        radius,
        owner_project_id,
        &notices,
        &existing,
    ))
}

/// A part, as a notice says it.
fn notice_part(part: &FoundPart) -> NoticePart<'_> {
    NoticePart {
        kind: &part.kind,
        external_id: Some(&part.external_id),
        name: part.name.as_deref(),
        region_name: part.region_name.as_deref(),
    }
}

/// What an incident on a part asks of [`prepare_for_incident`].
#[derive(Debug, Clone, Copy)]
pub struct IncidentOnAPart<'a> {
    /// Its project.
    pub project_id: Uuid,
    /// The OpenStack cloud it is on (the first its record is linked to).
    pub cloud_id: Option<Uuid>,
    /// Whether it is private.
    pub is_private: bool,
    /// The series that opened it.
    pub series_labels: Option<&'a Map<String, Value>>,
    /// Its monitor's steps.
    pub monitor_steps: Option<&'a Value>,
    /// Now.
    pub now: DateTime<Utc>,
}

/// `prepareForIncident`: who is to be told of an incident on a part, decided before the incident
/// exists (`OpenStackIncidentNotices`), for its create to hand over. `None` when nobody is to be
/// told and nothing is to be said: a series that names no part is about nothing a project would
/// recognise, a private incident stays between its people, and a worker someone disabled takes
/// nothing from what a project runs. What could not be read is decided once the incident exists:
/// then this hands over what to decide it from.
#[cfg(any(test, feature = "testkit"))]
pub async fn prepare_for_incident(
    service: &PgService,
    pool: &PgPool,
    incident: &IncidentOnAPart<'_>,
) -> Option<Value> {
    let context = describe_series_with_clickhouse(
        pool,
        None,
        incident.project_id,
        incident.cloud_id,
        incident.series_labels,
        incident.monitor_steps,
    )
    .await;
    prepare_for_incident_in(
        service,
        pool,
        incident,
        context.as_ref().map(Option::as_ref),
    )
    .await
}

/// `OpenStackAlertContext.describeSeries`: what the series of a record linked to `cloud_id` is
/// about, what it takes with it (including busiest instances when `clickhouse` is present), and
/// whose that is — for its description, its notices, and scoped rules. None for a record of no
/// cloud or no series.
pub async fn describe_series_with_clickhouse(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    cloud_id: Option<Uuid>,
    series_labels: Option<&Map<String, Value>>,
    monitor_steps: Option<&Value>,
) -> Result<Option<AlertContext>, sqlx::Error> {
    let (Some(cloud_id), Some(labels)) = (cloud_id, series_labels) else {
        return Ok(None);
    };
    let metric_names = metric_names_of_monitor(monitor_steps);
    let context = alert_context_full(
        pool,
        clickhouse,
        project_id,
        cloud_id,
        Some(labels),
        &metric_names,
        Utc::now(),
    );
    context.await.map(Some)
}

/// [`prepare_for_incident`], of what its series is about, read already
/// ([`describe_series_with_clickhouse`]).
pub async fn prepare_for_incident_in(
    service: &PgService,
    pool: &PgPool,
    incident: &IncidentOnAPart<'_>,
    context: Result<Option<&AlertContext>, &sqlx::Error>,
) -> Option<Value> {
    let cloud_id = incident.cloud_id?;
    let series_labels = incident.series_labels?;
    if incident.is_private || is_monitor_of_disabled_workers(incident.monitor_steps) {
        return None;
    }
    let project_id = incident.project_id;
    let decided = match context {
        Ok(context) => {
            decide_for_incident(service, pool, project_id, cloud_id, context?, incident.now).await
        }
        Err(error) => Err(error.to_string()),
    };
    decided.unwrap_or_else(|error| {
        tracing::warn!(
            "Who to tell about an OpenStack incident is decided once it can be read: {error}"
        );
        Some(json!(UndecidedIncident {
            open_stack_cloud_id: cloud_id,
            series_labels: series_labels.clone(),
            metric_names: metric_names_of_monitor(incident.monitor_steps),
            occurred_at: incident.now,
        }))
    })
}

/// Who is told of an incident on the part that `context` is about, as an incident's create hands
/// it over; none when nobody is, and there is nothing to say.
async fn decide_for_incident(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    context: &AlertContext,
    occurred_at: DateTime<Utc>,
) -> Result<Option<Value>, String> {
    let Some(part) = &context.part else {
        return Ok(None);
    };
    let radius = context.radius.as_ref();
    let owner = context.project_id.as_deref();
    let decision = decide(service, pool, project_id, cloud_id, radius, owner).await?;
    let line = describe_decision(&decision);
    if decision.told.is_empty() && line.is_none() {
        return Ok(None);
    }
    let of = FactsOf {
        event: NoticeEvent::IncidentOpened,
        part: notice_part(part),
        zone_name: None,
        occurred_at,
        starts_at: None,
        ends_at: None,
    };
    let told: Vec<Value> = decision
        .told
        .iter()
        .map(|told| {
            json!({
                "openStackProjectNoticeId": told.notice.id,
                "openStackProjectId": told.project.project_id,
                "facts": notice_facts(told, &of),
            })
        })
        .collect();
    Ok(Some(json!({
        "openStackCloudId": cloud_id.to_string(),
        "partKey": notice_part_key(&notice_part(part)),
        "told": told,
        "line": line.map(|line| line.into_string()),
    })))
}

/// What an incident on a part hands over when it could not be read whom to tell: what that is
/// decided from later.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UndecidedIncident {
    open_stack_cloud_id: Uuid,
    series_labels: Map<String, Value>,
    /// The metrics its monitor asks for.
    metric_names: Vec<String>,
    /// When it was opened.
    occurred_at: DateTime<Utc>,
}

impl UndecidedIncident {
    async fn decide(&self, deps: &ExecutorDeps, project_id: Uuid) -> Result<Option<Value>, String> {
        let (pool, cloud_id) = (&deps.pool, self.open_stack_cloud_id);
        let labels = Some(&self.series_labels);
        let context = alert_context_full(
            pool,
            None,
            project_id,
            cloud_id,
            labels,
            &self.metric_names,
            Utc::now(),
        );
        let context = context.await.map_err(|error| error.to_string())?;
        let at = self.occurred_at;
        decide_for_incident(&deps.service, pool, project_id, cloud_id, &context, at).await
    }
}

/// What the projects that use a part are owed of an incident on it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IncidentNotices {
    project_id: Uuid,
    incident_id: Uuid,
    /// What its create handed over ([`prepare_for_incident`]).
    notices: Value,
}

#[async_trait]
impl Notice for IncidentNotices {
    const JOB: &'static str = "OpenStack:RecordIncidentNotices";
    const DOMAIN: JobDomain = JobDomain::Virtualization;

    /// Writes down whom `OpenStack:SendProjectNotices` tells. An incident that is private by now
    /// stays between its people.
    async fn tell(
        &self,
        deps: &ExecutorDeps,
        _telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        let is_there: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM "Incident" WHERE "_id" = $1
                              AND "isPrivate" IS NOT TRUE AND "deletedAt" IS NULL)"#,
        )
        .bind(self.incident_id)
        .fetch_one(&deps.pool)
        .await
        .map_err(failed)?;
        if !is_there {
            return Ok(());
        }
        let undecided = serde_json::from_value::<UndecidedIncident>(self.notices.clone());
        let notices = match undecided {
            Ok(incident) => incident
                .decide(deps, self.project_id)
                .await
                .map_err(HandlerError::Failed)?,
            Err(_) => Some(self.notices.clone()),
        };
        let Some(Value::Object(notices)) = notices else {
            return Ok(());
        };
        record_prepared_for_incident(
            &deps.service,
            &deps.pool,
            self.project_id,
            self.incident_id,
            &notices,
        )
        .await
        .map_err(failed)
    }
}

/// What the projects that use a cloud's hosts and zones are owed of a maintenance event on them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MaintenanceNotices {
    scheduled_maintenance_id: Uuid,
    /// When the event was made.
    planned_at: DateTime<Utc>,
}

#[async_trait]
impl Notice for MaintenanceNotices {
    const JOB: &'static str = "OpenStack:RecordMaintenanceNotices";
    const DOMAIN: JobDomain = JobDomain::Virtualization;

    /// Decides whom `OpenStack:SendProjectNotices` tells, and writes it down.
    async fn tell(
        &self,
        deps: &ExecutorDeps,
        _telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        type Event = (
            Uuid,
            Option<Value>,
            Option<DateTime<Utc>>,
            Option<DateTime<Utc>>,
        );
        let event: Option<Event> = sqlx::query_as(
            r#"SELECT "projectId", "openStackParts", "startsAt", "endsAt"
               FROM "ScheduledMaintenance" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(self.scheduled_maintenance_id)
        .fetch_optional(&deps.pool)
        .await
        .map_err(failed)?;
        let Some((project_id, open_stack_parts, starts_at, ends_at)) = event else {
            return Ok(());
        };
        let event = MaintenanceOnParts {
            project_id,
            scheduled_maintenance_id: self.scheduled_maintenance_id,
            open_stack_parts: open_stack_parts.as_ref(),
            starts_at,
            ends_at,
            now: self.planned_at,
        };
        record_for_maintenance(&deps.service, &deps.pool, &event)
            .await
            .map_err(HandlerError::Failed)
    }
}

/// What a maintenance event asks of [`record_for_maintenance`].
#[derive(Debug, Clone, Copy)]
struct MaintenanceOnParts<'a> {
    /// Its project.
    project_id: Uuid,
    /// The event.
    scheduled_maintenance_id: Uuid,
    /// Its parts, as kept (`openStackParts`).
    open_stack_parts: Option<&'a Value>,
    /// When the work starts.
    starts_at: Option<DateTime<Utc>>,
    /// When it ends.
    ends_at: Option<DateTime<Utc>>,
    /// When it was made.
    now: DateTime<Utc>,
}

/// An event's parts, those of each cloud together.
fn parts_by_cloud(open_stack_parts: Option<&Value>) -> Vec<(String, Vec<MaintenancePart>)> {
    let mut by_cloud: Vec<(String, Vec<MaintenancePart>)> = Vec::new();
    for part in read_maintenance_parts(open_stack_parts) {
        let of_cloud = by_cloud
            .iter_mut()
            .find(|(cloud, _)| *cloud == part.open_stack_cloud_id);
        match of_cloud {
            Some((_, parts)) => parts.push(part),
            None => by_cloud.push((part.open_stack_cloud_id.clone(), vec![part])),
        }
    }
    by_cloud
}

/// `OpenStackMaintenanceReach.nameInFeed`: writes one `ScheduledMaintenanceUpdated` (Indigo 500)
/// feed item per cloud naming what the maintenance event's OpenStack hosts/zones affect, or
/// stating that OpenStack holds nothing of any project on those parts now. Never fails: errors
/// are logged so the maintenance event is still created.
pub async fn name_maintenance_reach_in_feed(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    scheduled_maintenance_id: Uuid,
    open_stack_parts: Option<&Value>,
) {
    if let Err(error) = try_name_maintenance_reach_in_feed(
        service,
        pool,
        project_id,
        scheduled_maintenance_id,
        open_stack_parts,
    )
    .await
    {
        tracing::error!("Could not name what an OpenStack maintenance event affects: {error}");
    }
}

async fn try_name_maintenance_reach_in_feed(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    scheduled_maintenance_id: Uuid,
    open_stack_parts: Option<&Value>,
) -> Result<(), String> {
    for (cloud, cloud_parts) in parts_by_cloud(open_stack_parts) {
        let cloud_id = Uuid::parse_str(&cloud)
            .map_err(|_| format!("{cloud} is not an OpenStack cloud's id"))?;
        let radius = maintenance_reach(pool, project_id, cloud_id, &cloud_parts)
            .await
            .map_err(|error| error.to_string())?;
        let lines = maintenance_reach_feed_markdown(&radius);
        create_feed_item_once(
            service,
            SCHEDULED_MAINTENANCE_FEED,
            FeedItem {
                record_id: scheduled_maintenance_id.to_string(),
                project_id: project_id.to_string(),
                event_type: "ScheduledMaintenanceUpdated".to_string(),
                feed_info_in_markdown: lines,
                display_color: Some(INDIGO_500.to_string()),
                ..FeedItem::default()
            },
        )
        .await;
    }
    Ok(())
}

/// `recordForMaintenance`: a maintenance event on a host or a zone: one notice for a project
/// however many parts it names, written down, and its feed says who is told. What fails for one
/// cloud leaves the others as they are.
async fn record_for_maintenance(
    service: &PgService,
    pool: &PgPool,
    event: &MaintenanceOnParts<'_>,
) -> Result<(), String> {
    let mut failures = Vec::new();
    for (cloud, parts) in parts_by_cloud(event.open_stack_parts) {
        let Ok(cloud_id) = Uuid::parse_str(&cloud) else {
            tracing::error!(
                "Nobody is told of maintenance on {cloud}: it is no OpenStack cloud's id"
            );
            continue;
        };
        if let Err(error) = record_for_cloud(service, pool, event, cloud_id, &parts).await {
            failures.push(format!("cloud {cloud}: {error}"));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("; "))
    }
}

/// [`record_for_maintenance`] of the event's parts of one cloud.
async fn record_for_cloud(
    service: &PgService,
    pool: &PgPool,
    maintenance: &MaintenanceOnParts<'_>,
    cloud_id: Uuid,
    parts: &[MaintenancePart],
) -> Result<(), String> {
    let Some(first) = parts.first() else {
        return Ok(());
    };
    let (project_id, scheduled_maintenance_id) =
        (maintenance.project_id, maintenance.scheduled_maintenance_id);
    let radius = maintenance_reach(pool, project_id, cloud_id, parts)
        .await
        .map_err(|error| error.to_string())?;
    let decision = decide(service, pool, project_id, cloud_id, Some(&radius), None).await?;
    let is_one_zone = parts.len() == 1 && first.kind == MaintenancePartKind::AvailabilityZone;
    let of = FactsOf {
        event: NoticeEvent::MaintenancePlanned,
        part: NoticePart {
            kind: if is_one_zone {
                MaintenancePartKind::AvailabilityZone.as_str()
            } else {
                "Hypervisor"
            },
            external_id: None,
            name: None,
            region_name: first.region_name.as_deref(),
        },
        zone_name: is_one_zone.then_some(first.name.as_str()),
        occurred_at: maintenance.now,
        starts_at: maintenance.starts_at,
        ends_at: maintenance.ends_at,
    };
    let rows: Vec<DeliveryToRecord> = decision
        .told
        .iter()
        .map(|told| DeliveryToRecord {
            project_id,
            open_stack_cloud_id: cloud_id,
            open_stack_project_notice_id: told.notice.id.clone(),
            open_stack_project_id: told.project.project_id.clone(),
            event: NoticeEvent::MaintenancePlanned.as_str().to_string(),
            dedupe_key: format!("maintenance:{scheduled_maintenance_id}:planned"),
            part_key: format!("maintenance:{scheduled_maintenance_id}"),
            incident_id: None,
            scheduled_maintenance_id: Some(scheduled_maintenance_id),
            facts: serde_json::to_value(notice_facts(told, &of)).unwrap_or_else(|_| json!({})),
        })
        .collect();
    record_if_new(pool, &rows)
        .await
        .map_err(|error| error.to_string())?;
    if let Some(line) = describe_decision(&decision) {
        let said = FeedItem {
            record_id: scheduled_maintenance_id.to_string(),
            project_id: project_id.to_string(),
            event_type: SUBSCRIBER_NOTIFICATION_SENT.to_string(),
            feed_info_in_markdown: line.into_string(),
            display_color: Some(INDIGO_500.to_string()),
            ..FeedItem::default()
        };
        try_create_feed_item_once(service, SCHEDULED_MAINTENANCE_FEED, said)
            .await
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// The id a record holds in `column`.
fn id_of(row: &PgRow, column: &str) -> Option<Uuid> {
    let id = row.get(column).and_then(Value::as_str);
    id.and_then(|id| Uuid::parse_str(id).ok())
}

/// What `IncidentService` does for the projects that use the part an incident is on: the notices
/// a monitor hands over with its create (`miscDataProps.monitorCreateAdditions.openStackNotices`,
/// from OneUptime's own write only) are owed with the incident.
#[derive(Debug, Default, Clone, Copy)]
struct IncidentNoticeHooks;

#[async_trait]
impl ModelHooks for IncidentNoticeHooks {
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let create_by = &on_create.create_by;
        let additions = create_by.misc_data_props.get("monitorCreateAdditions");
        let handed_over = additions
            .filter(|_| create_by.props.is_root)
            .and_then(|additions| additions.get("openStackNotices"))
            .filter(|notices| notices.is_object());
        let id = |column: &str| id_of(&create_by.data, column);
        let (Some(notices), Some(project_id), Some(incident_id)) =
            (handed_over, id("projectId"), id("_id"))
        else {
            return Ok(());
        };
        let owed = IncidentNotices {
            project_id,
            incident_id,
            notices: notices.clone(),
        };
        let name = format!("openstack-incident:{incident_id}");
        let writes = &mut on_create.create_by.writes;
        writes.push(Arc::new(owed.owed(name)));
        Ok(())
    }
}

/// What `ScheduledMaintenanceService` does for the OpenStack parts an event is on: kept as
/// `readOpenStackMaintenanceParts` reads them, and its notices owed with the event.
#[derive(Debug, Default, Clone, Copy)]
struct MaintenanceNoticeHooks;

#[async_trait]
impl ModelHooks for MaintenanceNoticeHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if let Some(parts) = create_by.data.get("openStackParts") {
            let parts = serde_json::to_value(read_maintenance_parts(Some(parts)))
                .unwrap_or_else(|_| json!([]));
            create_by.data.insert("openStackParts".to_string(), parts);
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let event = &on_create.create_by.data;
        let parts = read_maintenance_parts(event.get("openStackParts"));
        let id = id_of(event, "_id").filter(|_| !parts.is_empty());
        if let Some(scheduled_maintenance_id) = id {
            let owed = MaintenanceNotices {
                scheduled_maintenance_id,
                planned_at: Utc::now(),
            };
            let name = format!("openstack-maintenance:{scheduled_maintenance_id}");
            let writes = &mut on_create.create_by.writes;
            writes.push(Arc::new(owed.owed(name)));
        }
        Ok(())
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let (Some(project_id), Some(scheduled_maintenance_id), Some(pool)) = (
            id_of(&created, "projectId"),
            id_of(&created, "_id"),
            ctx.service.primary_pool(),
        ) else {
            return Ok(created);
        };
        name_maintenance_reach_in_feed(
            ctx.service,
            pool,
            project_id,
            scheduled_maintenance_id,
            created.get("openStackParts"),
        )
        .await;
        Ok(created)
    }
}

/// Puts what writes down who is to be told after an incident's own hooks, and after a scheduled
/// maintenance event's.
pub fn register_notice_hooks(registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
    registry.register_additional("Incident", Arc::new(IncidentNoticeHooks))?;
    registry.register_additional("ScheduledMaintenance", Arc::new(MaintenanceNoticeHooks))
}

/// Puts the jobs that write down who is to be told on the worker's executors.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    register_notice::<IncidentNotices>(registry, deps);
    register_notice::<MaintenanceNotices>(registry, deps);
}
