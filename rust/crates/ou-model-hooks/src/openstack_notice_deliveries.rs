//! WRITING DOWN WHO IS TO BE TOLD (Node's `OpenStackProjectNoticeDeliveryService.recordIfNew`
//! and `OpenStackProjectNotices.recordPreparedForIncident`).
//!
//! What a part's notices tell is decided where a monitor opens an incident on it, before the
//! incident exists, and handed over with its create (`miscDataProps.monitorCreateAdditions
//! .openStackNotices`): the incident's first steps write it down here, one delivery per recipient,
//! `Pending`, for `OpenStack:SendProjectNotices` to send. Each is written at most once, however
//! often this runs, so a step run again after a stop writes its feed line again only if it wrote a
//! notice the first run did not.

use crate::feed::{create_feed_item, FeedItem};
use crate::incident_feed::INCIDENT_FEED;
use crate::note_entries::INDIGO_500;
use ou_db_pg::PgService;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// The status a delivery is written in (`OpenStackProjectNoticeDeliveryStatus.Pending`).
pub const PENDING: &str = "Pending";

/// What an incident's feed says of who is told (`IncidentFeedEventType.SubscriberNotificationSent`).
pub const SUBSCRIBER_NOTIFICATION_SENT: &str = "SubscriberNotificationSent";

/// One delivery to write down (`OpenStackProjectNoticeDeliveryToRecord`).
#[derive(Debug, Clone, PartialEq)]
pub struct DeliveryToRecord {
    /// The OneUptime project.
    pub project_id: Uuid,
    /// The cloud.
    pub open_stack_cloud_id: Uuid,
    /// The notice that tells.
    pub open_stack_project_notice_id: String,
    /// The OpenStack project told.
    pub open_stack_project_id: String,
    /// What it is of (`OpenStackProjectNoticeEvent`).
    pub event: String,
    /// What makes it the one delivery of its notice and event.
    pub dedupe_key: String,
    /// What makes two failures the same to whoever is told.
    pub part_key: String,
    /// The incident it is of.
    pub incident_id: Option<Uuid>,
    /// The maintenance event it is of.
    pub scheduled_maintenance_id: Option<Uuid>,
    /// What it says.
    pub facts: Value,
}

/// `recordIfNew`: each delivery at most once, however many times this is called; how many are new.
pub async fn record_if_new(pool: &PgPool, rows: &[DeliveryToRecord]) -> Result<u64, sqlx::Error> {
    if rows.is_empty() {
        return Ok(0);
    }
    let rows: Vec<Value> = rows
        .iter()
        .map(|row| {
            json!({
                "projectId": row.project_id.to_string(),
                "openStackCloudId": row.open_stack_cloud_id.to_string(),
                "openStackProjectNoticeId": row.open_stack_project_notice_id,
                "openStackProjectId": row.open_stack_project_id,
                "event": row.event,
                "dedupeKey": row.dedupe_key,
                "partKey": row.part_key,
                "incidentId": row.incident_id.map(|id| id.to_string()),
                "scheduledMaintenanceId": row.scheduled_maintenance_id.map(|id| id.to_string()),
                "facts": row.facts,
            })
        })
        .collect();
    let inserted = sqlx::query(
        r#"INSERT INTO "OpenStackProjectNoticeDelivery" (
             "projectId", "openStackCloudId", "openStackProjectNoticeId", "openStackProjectId", "event",
             "dedupeKey", "partKey", "incidentId", "scheduledMaintenanceId", "facts", "status", "attempts", "version"
           )
           SELECT row."projectId"::uuid, row."openStackCloudId"::uuid, row."openStackProjectNoticeId"::uuid,
                  row."openStackProjectId", row."event", row."dedupeKey", row."partKey",
                  row."incidentId"::uuid, row."scheduledMaintenanceId"::uuid, row."facts",
                  'Pending', 0, 1
           FROM jsonb_to_recordset($1::jsonb) AS row(
             "projectId" text, "openStackCloudId" text, "openStackProjectNoticeId" text,
             "openStackProjectId" text, "event" text, "dedupeKey" text, "partKey" text,
             "incidentId" text, "scheduledMaintenanceId" text, "facts" jsonb
           )
           ON CONFLICT ("openStackProjectNoticeId", "dedupeKey") DO NOTHING
           RETURNING "_id""#,
    )
    .bind(Value::Array(rows).to_string())
    .fetch_all(pool)
    .await?;
    Ok(inserted.len() as u64)
}

/// The notices an incident's create hands over, read back (`OpenStackIncidentNotices`).
#[derive(Debug, Clone, PartialEq)]
struct IncidentNotices {
    open_stack_cloud_id: Uuid,
    part_key: String,
    told: Vec<(String, String, Value)>,
    line: Option<String>,
}

fn read_incident_notices(notices: &Map<String, Value>) -> Option<IncidentNotices> {
    let text = |value: Option<&Value>| value.and_then(Value::as_str).map(str::to_string);
    Some(IncidentNotices {
        open_stack_cloud_id: Uuid::parse_str(notices.get("openStackCloudId")?.as_str()?).ok()?,
        part_key: text(notices.get("partKey"))?,
        told: notices
            .get("told")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|told| {
                Some((
                    text(told.get("openStackProjectNoticeId"))?,
                    text(told.get("openStackProjectId"))?,
                    told.get("facts").cloned().unwrap_or_else(|| json!({})),
                ))
            })
            .collect(),
        line: text(notices.get("line")).filter(|line| !line.is_empty()),
    })
}

/// `recordPreparedForIncident`: writes down the notices a monitor decided on, once the incident
/// exists, and says so in its feed. Never fails the incident: a failure is logged.
pub async fn record_prepared_for_incident(
    service: &PgService,
    pool: &PgPool,
    project_id: &str,
    incident_id: &str,
    notices: &Map<String, Value>,
) {
    let (Ok(project), Ok(incident)) = (Uuid::parse_str(project_id), Uuid::parse_str(incident_id))
    else {
        return;
    };
    let Some(notices) = read_incident_notices(notices) else {
        tracing::error!(
            "Could not write down who to tell about an OpenStack incident: what was handed over is not a notice"
        );
        return;
    };
    let rows: Vec<DeliveryToRecord> = notices
        .told
        .iter()
        .map(
            |(notice_id, open_stack_project_id, facts)| DeliveryToRecord {
                project_id: project,
                open_stack_cloud_id: notices.open_stack_cloud_id,
                open_stack_project_notice_id: notice_id.clone(),
                open_stack_project_id: open_stack_project_id.clone(),
                event: "Incident Opened".to_string(),
                dedupe_key: format!("incident:{incident}:opened"),
                part_key: notices.part_key.clone(),
                incident_id: Some(incident),
                scheduled_maintenance_id: None,
                facts: facts.clone(),
            },
        )
        .collect();
    let written = match record_if_new(pool, &rows).await {
        Ok(written) => written,
        Err(error) => {
            tracing::error!(
                "Could not write down who to tell about an OpenStack incident: {error}"
            );
            return;
        }
    };
    if let Some(line) = notices.line {
        if notices.told.is_empty() || written > 0 {
            create_feed_item(
                service,
                INCIDENT_FEED,
                FeedItem {
                    record_id: incident_id.to_string(),
                    project_id: project_id.to_string(),
                    event_type: SUBSCRIBER_NOTIFICATION_SENT.to_string(),
                    feed_info_in_markdown: line,
                    display_color: Some(INDIGO_500.to_string()),
                    ..FeedItem::default()
                },
            )
            .await;
        }
    }
}
