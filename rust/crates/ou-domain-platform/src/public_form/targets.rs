//! Target record creation (Incident, Scheduled Maintenance, Alert) from validated public form submissions.

use super::submission::{
    answer_uuids, format_number_with_prefix, merge_uuids, pg_filter_project_ids,
    pg_filter_project_owner_users, resolve_submission_title, resolve_template_fallback_ids,
    slug_of, target_setting_bool, target_setting_uuid, target_setting_uuids, SortedFormAnswers,
};
use super::validation::parse_datetime_answer;
use super::*;
use crate::pg_store::{failed, SYSTEM_ACTOR};
use crate::state::FormRecord;
use crate::PlatformError;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

#[derive(Default)]
struct IncidentTemplateDefaults {
    template_id: Option<Uuid>,
    severity: Option<Uuid>,
    state: Option<Uuid>,
    change_monitor_status: Option<Uuid>,
    is_scoped_to_status_pages: bool,
    description: Option<String>,
    custom_fields: Map<String, Value>,
    label_ids: Vec<Uuid>,
    monitor_ids: Vec<Uuid>,
    policy_ids: Vec<Uuid>,
    status_page_ids: Vec<Uuid>,
    host_ids: Vec<Uuid>,
    k8s_ids: Vec<Uuid>,
    docker_ids: Vec<Uuid>,
    podman_ids: Vec<Uuid>,
    service_ids: Vec<Uuid>,
    owner_users: Vec<Uuid>,
    owner_teams: Vec<Uuid>,
}

async fn load_incident_template_defaults(
    pool: &PgPool,
    project_uuid: Uuid,
    settings: Option<&Value>,
) -> Result<IncidentTemplateDefaults, PlatformError> {
    let template_id = match target_setting_uuid(settings, "incidentTemplateId") {
        Some(tid) => {
            let exists: bool = sqlx::query_scalar(
                r#"SELECT EXISTS(
                       SELECT 1 FROM "IncidentTemplate"
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                   )"#,
            )
            .bind(tid)
            .bind(project_uuid)
            .fetch_one(pool)
            .await
            .map_err(failed)?;
            exists.then_some(tid)
        }
        None => None,
    };

    let mut tpl = IncidentTemplateDefaults {
        template_id,
        ..Default::default()
    };

    let Some(tid) = template_id else {
        return Ok(tpl);
    };

    if let Some(row) = sqlx::query(
        r#"SELECT "incidentSeverityId", "initialIncidentStateId", "changeMonitorStatusToId",
                  COALESCE("isScopedToStatusPages", FALSE) AS "isScopedToStatusPages",
                  "description", "customFields"
           FROM "IncidentTemplate"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(tid)
    .bind(project_uuid)
    .fetch_optional(pool)
    .await
    .map_err(failed)?
    {
        tpl.severity = row.try_get("incidentSeverityId").map_err(failed)?;
        tpl.state = row.try_get("initialIncidentStateId").map_err(failed)?;
        tpl.change_monitor_status = row.try_get("changeMonitorStatusToId").map_err(failed)?;
        tpl.is_scoped_to_status_pages = row.try_get("isScopedToStatusPages").map_err(failed)?;
        tpl.description = row
            .try_get::<Option<String>, _>("description")
            .map_err(failed)?
            .filter(|s| !s.is_empty());
        if let Some(Value::Object(cf)) = row
            .try_get::<Option<Value>, _>("customFields")
            .map_err(failed)?
        {
            tpl.custom_fields = cf;
        }
    }
    tpl.label_ids = sqlx::query_scalar(
        r#"SELECT "labelId" FROM "IncidentTemplateLabel" WHERE "incidentTemplateId" = $1"#,
    )
    .bind(tid)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    tpl.monitor_ids = sqlx::query_scalar(
        r#"SELECT "monitorId" FROM "IncidentTemplateMonitor" WHERE "incidentTemplateId" = $1"#,
    )
    .bind(tid)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    tpl.policy_ids = sqlx::query_scalar(
        r#"SELECT "onCallDutyPolicyId" FROM "IncidentTemplateOnCallDutyPolicy" WHERE "incidentTemplateId" = $1"#,
    )
    .bind(tid)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    tpl.status_page_ids = sqlx::query_scalar(
        r#"SELECT "statusPageId" FROM "IncidentTemplateStatusPage" WHERE "incidentTemplateId" = $1"#,
    )
    .bind(tid)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    tpl.host_ids = sqlx::query_scalar(
        r#"SELECT "hostId" FROM "IncidentTemplateHost" WHERE "incidentTemplateId" = $1"#,
    )
    .bind(tid)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    tpl.k8s_ids = sqlx::query_scalar(
        r#"SELECT "kubernetesClusterId" FROM "IncidentTemplateKubernetesCluster" WHERE "incidentTemplateId" = $1"#,
    )
    .bind(tid)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    tpl.docker_ids = sqlx::query_scalar(
        r#"SELECT "dockerHostId" FROM "IncidentTemplateDockerHost" WHERE "incidentTemplateId" = $1"#,
    )
    .bind(tid)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    tpl.podman_ids = sqlx::query_scalar(
        r#"SELECT "podmanHostId" FROM "IncidentTemplatePodmanHost" WHERE "incidentTemplateId" = $1"#,
    )
    .bind(tid)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    tpl.service_ids = sqlx::query_scalar(
        r#"SELECT "serviceId" FROM "IncidentTemplateService" WHERE "incidentTemplateId" = $1"#,
    )
    .bind(tid)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    tpl.owner_users = sqlx::query_scalar(
        r#"SELECT "userId" FROM "IncidentTemplateOwnerUser"
           WHERE "incidentTemplateId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(tid)
    .bind(project_uuid)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    tpl.owner_teams = sqlx::query_scalar(
        r#"SELECT "teamId" FROM "IncidentTemplateOwnerTeam"
           WHERE "incidentTemplateId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(tid)
    .bind(project_uuid)
    .fetch_all(pool)
    .await
    .map_err(failed)?;

    Ok(tpl)
}

async fn pg_attach_incident_relations(
    pool: &PgPool,
    project_uuid: Uuid,
    incident_uuid: Uuid,
    settings: Option<&Value>,
    sorted: &SortedFormAnswers,
    tpl: &IncidentTemplateDefaults,
    final_status_pages: &[Uuid],
) -> Result<(), PlatformError> {
    // Attach project-scoped labels, monitors, and on-call policies: the
    // template's list applies ONLY when answers + form targetSettings yield none
    // (`IncidentFormTarget.create` + `IncidentService.onBeforeCreate` template branch).
    let explicit_labels = pg_filter_project_ids(
        pool,
        "Label",
        project_uuid,
        &merge_uuids(
            answer_uuids(sorted.target_fields.get("labels")),
            target_setting_uuids(settings, "labelIds"),
        ),
    )
    .await?;
    let template_labels = if explicit_labels.is_empty() {
        pg_filter_project_ids(pool, "Label", project_uuid, &tpl.label_ids).await?
    } else {
        Vec::new()
    };
    for lid in resolve_template_fallback_ids(explicit_labels, template_labels) {
        sqlx::query(
            r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(incident_uuid)
        .bind(lid)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    let explicit_monitors = pg_filter_project_ids(
        pool,
        "Monitor",
        project_uuid,
        &merge_uuids(
            answer_uuids(sorted.target_fields.get("monitors")),
            target_setting_uuids(settings, "monitorIds"),
        ),
    )
    .await?;
    let template_monitors = if explicit_monitors.is_empty() {
        pg_filter_project_ids(pool, "Monitor", project_uuid, &tpl.monitor_ids).await?
    } else {
        Vec::new()
    };
    for mid in resolve_template_fallback_ids(explicit_monitors, template_monitors) {
        sqlx::query(
            r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(incident_uuid)
        .bind(mid)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    let explicit_policies = pg_filter_project_ids(
        pool,
        "OnCallDutyPolicy",
        project_uuid,
        &target_setting_uuids(settings, "onCallDutyPolicyIds"),
    )
    .await?;
    let template_policies = if explicit_policies.is_empty() {
        pg_filter_project_ids(pool, "OnCallDutyPolicy", project_uuid, &tpl.policy_ids).await?
    } else {
        Vec::new()
    };
    for pid in resolve_template_fallback_ids(explicit_policies, template_policies) {
        sqlx::query(
            r#"INSERT INTO "IncidentOnCallDutyPolicy" ("incidentId", "onCallDutyPolicyId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(incident_uuid)
        .bind(pid)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    for &spid in final_status_pages {
        sqlx::query(
            r#"INSERT INTO "IncidentStatusPage" ("incidentId", "statusPageId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(incident_uuid)
        .bind(spid)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    for hid in pg_filter_project_ids(pool, "Host", project_uuid, &tpl.host_ids).await? {
        sqlx::query(
            r#"INSERT INTO "IncidentHost" ("incidentId", "hostId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(incident_uuid)
        .bind(hid)
        .execute(pool)
        .await
        .map_err(failed)?;
    }
    for kid in pg_filter_project_ids(pool, "KubernetesCluster", project_uuid, &tpl.k8s_ids).await? {
        sqlx::query(
            r#"INSERT INTO "IncidentKubernetesCluster" ("incidentId", "kubernetesClusterId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(incident_uuid)
        .bind(kid)
        .execute(pool)
        .await
        .map_err(failed)?;
    }
    for did in pg_filter_project_ids(pool, "DockerHost", project_uuid, &tpl.docker_ids).await? {
        sqlx::query(
            r#"INSERT INTO "IncidentDockerHost" ("incidentId", "dockerHostId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(incident_uuid)
        .bind(did)
        .execute(pool)
        .await
        .map_err(failed)?;
    }
    for phid in pg_filter_project_ids(pool, "PodmanHost", project_uuid, &tpl.podman_ids).await? {
        sqlx::query(
            r#"INSERT INTO "IncidentPodmanHost" ("incidentId", "podmanHostId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(incident_uuid)
        .bind(phid)
        .execute(pool)
        .await
        .map_err(failed)?;
    }
    for sid in pg_filter_project_ids(pool, "Service", project_uuid, &tpl.service_ids).await? {
        sqlx::query(
            r#"INSERT INTO "IncidentService" ("incidentId", "serviceId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(incident_uuid)
        .bind(sid)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    let all_owner_users = merge_uuids(
        target_setting_uuids(settings, "ownerUserIds"),
        tpl.owner_users.clone(),
    );
    for uid in pg_filter_project_owner_users(pool, project_uuid, &all_owner_users).await? {
        sqlx::query(
            r#"INSERT INTO "IncidentOwnerUser" (
                   "_id", "projectId", "userId", "incidentId",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, 1, $5, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_uuid)
        .bind(uid)
        .bind(incident_uuid)
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    let all_owner_teams = merge_uuids(
        target_setting_uuids(settings, "ownerTeamIds"),
        tpl.owner_teams.clone(),
    );
    for tid in pg_filter_project_ids(pool, "Team", project_uuid, &all_owner_teams).await? {
        sqlx::query(
            r#"INSERT INTO "IncidentOwnerTeam" (
                   "_id", "projectId", "teamId", "incidentId",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, 1, $5, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_uuid)
        .bind(tid)
        .bind(incident_uuid)
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    Ok(())
}

async fn pg_insert_incident_note(
    pool: &PgPool,
    project_uuid: Uuid,
    incident_uuid: Uuid,
    note_body: &str,
    attachment_file_ids: &[Uuid],
) -> Result<(), PlatformError> {
    let note_uuid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentInternalNote" (
               "_id", "projectId", "incidentId", "createdByUserId", "note",
               "postedAt", "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, NULL, $4, NOW(), 1, $5, NOW(), NOW())"#,
    )
    .bind(note_uuid)
    .bind(project_uuid)
    .bind(incident_uuid)
    .bind(note_body)
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await
    .map_err(failed)?;

    for file_id in attachment_file_ids {
        sqlx::query(
            r#"INSERT INTO "IncidentInternalNoteFile" ("incidentInternalNoteId", "fileId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(note_uuid)
        .bind(*file_id)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    Ok(())
}

pub(super) async fn pg_create_incident(
    pool: &PgPool,
    project_uuid: Uuid,
    form: &FormRecord,
    sorted: &SortedFormAnswers,
    note_body: &str,
) -> Result<(Uuid, Option<String>, String), PlatformError> {
    let settings = form.target_settings.as_ref();
    let tpl = load_incident_template_defaults(pool, project_uuid, settings).await?;

    // Resolve severity: submitter -> form targetSettings -> incidentTemplate -> 400.
    let answered_sev = answer_uuids(sorted.target_fields.get("incidentSeverityId"))
        .into_iter()
        .next();
    let settings_sev = match target_setting_uuid(settings, "incidentSeverityId") {
        Some(sid) => pg_filter_project_ids(pool, "IncidentSeverity", project_uuid, &[sid])
            .await?
            .into_iter()
            .next(),
        None => None,
    };
    let valid_tpl_sev = match tpl.severity {
        Some(sid) => pg_filter_project_ids(pool, "IncidentSeverity", project_uuid, &[sid])
            .await?
            .into_iter()
            .next(),
        None => None,
    };
    let severity_id = answered_sev
        .or(settings_sev)
        .or(valid_tpl_sev)
        .ok_or_else(|| PlatformError::BadData(FORM_NO_SEVERITY_MESSAGE.to_string()))?;

    // Resolve initial incident state: template initialIncidentStateId -> project isCreatedState -> lowest order.
    let valid_tpl_state = match tpl.state {
        Some(st) => pg_filter_project_ids(pool, "IncidentState", project_uuid, &[st])
            .await?
            .into_iter()
            .next(),
        None => None,
    };
    let state_id = match valid_tpl_state {
        Some(st) => st,
        None => sqlx::query_scalar::<_, Uuid>(
            r#"SELECT "_id" FROM "IncidentState"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "isCreatedState" DESC, "order" ASC, "createdAt" ASC
               LIMIT 1"#,
        )
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
        .map_err(failed)?
        .ok_or_else(|| {
            PlatformError::BadData("This project has no incident state configured.".to_string())
        })?,
    };

    // Merge custom fields: template defaults first, then submitter/form answers overwrite.
    let mut merged_custom_fields = tpl.custom_fields.clone();
    for (k, v) in &sorted.custom_fields {
        merged_custom_fields.insert(k.clone(), v.clone());
    }

    let title = resolve_submission_title(
        sorted.target_fields.get("title"),
        settings,
        form,
        FORM_INCIDENT_TITLE_MAX_LENGTH,
    );
    let description = sorted
        .target_fields
        .get("description")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .or_else(|| tpl.description.clone());
    let impact_started_at = sorted
        .target_fields
        .get("impactStartedAt")
        .and_then(Value::as_str)
        .and_then(parse_datetime_answer);

    // Atomically take next incident number.
    let counter_row: Option<(i32, Option<String>)> = sqlx::query_as(
        r#"UPDATE "Project"
           SET "incidentCounter" = CASE
               WHEN COALESCE("incidentCounter", 0) = 0
                 AND "incidentNumbersStartAt" IS NOT NULL
                 AND "incidentNumbersStartAt" > 0
                   THEN "incidentNumbersStartAt"
               ELSE COALESCE("incidentCounter", 0) + 1
           END
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           RETURNING "incidentCounter", "incidentNumberPrefix""#,
    )
    .bind(project_uuid)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    let (incident_number, prefix) = counter_row.unwrap_or((1, None));
    let number_with_prefix = format_number_with_prefix(prefix.as_deref(), incident_number);

    let valid_change_monitor_status = match tpl.change_monitor_status {
        Some(ms) => pg_filter_project_ids(pool, "MonitorStatus", project_uuid, &[ms])
            .await?
            .into_iter()
            .next(),
        None => None,
    };
    let final_status_pages =
        pg_filter_project_ids(pool, "StatusPage", project_uuid, &tpl.status_page_ids).await?;
    let is_scoped_to_status_pages = !final_status_pages.is_empty() || tpl.is_scoped_to_status_pages;

    let incident_uuid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "projectId", "title", "description", "slug",
               "createdByUserId", "currentIncidentStateId", "incidentSeverityId",
               "changeMonitorStatusToId",
               "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated",
               "subscriberNotificationStatusOnIncidentCreated",
               "customFields", "createdIncidentTemplateId",
               "incidentNumber", "incidentNumberWithPrefix",
               "isVisibleOnStatusPage", "isScopedToStatusPages", "isPrivate",
               "declaredAt", "impactStartedAt",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, $2, $3, $4, $5,
               NULL, $6, $7,
               $8,
               FALSE, 'Skipped',
               $9, $10,
               $11, $12,
               FALSE, $13, FALSE,
               NOW(), $14,
               1, $15, NOW(), NOW()
           )"#,
    )
    .bind(incident_uuid)
    .bind(project_uuid)
    .bind(&title)
    .bind(&description)
    .bind(slug_of(&title, "incident"))
    .bind(state_id)
    .bind(severity_id)
    .bind(valid_change_monitor_status)
    .bind(Value::Object(merged_custom_fields))
    .bind(tpl.template_id.map(|u| u.to_string()))
    .bind(incident_number)
    .bind(&number_with_prefix)
    .bind(is_scoped_to_status_pages)
    .bind(impact_started_at)
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await
    .map_err(failed)?;

    // Record initial state timeline entry.
    sqlx::query(
        r#"INSERT INTO "IncidentStateTimeline" (
               "_id", "projectId", "incidentId", "incidentStateId",
               "shouldStatusPageSubscribersBeNotified", "subscriberNotificationStatus",
               "startsAt", "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, FALSE, 'Skipped', NOW(), 1, $5, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_uuid)
    .bind(incident_uuid)
    .bind(state_id)
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await
    .map_err(failed)?;

    pg_attach_incident_relations(
        pool,
        project_uuid,
        incident_uuid,
        settings,
        sorted,
        &tpl,
        &final_status_pages,
    )
    .await?;

    pg_insert_incident_note(
        pool,
        project_uuid,
        incident_uuid,
        note_body,
        &sorted.note_attachment_file_ids,
    )
    .await?;

    Ok((incident_uuid, Some(number_with_prefix), title))
}

pub(super) async fn pg_create_scheduled_maintenance(
    pool: &PgPool,
    project_uuid: Uuid,
    form: &FormRecord,
    sorted: &SortedFormAnswers,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
    note_body: &str,
) -> Result<(Uuid, Option<String>, String), PlatformError> {
    let settings = form.target_settings.as_ref();
    let is_visible = target_setting_bool(settings, "isVisibleOnStatusPage");
    let notify_subscribers = target_setting_bool(settings, "notifySubscribers");

    let state_id = sqlx::query_scalar::<_, Uuid>(
        r#"SELECT "_id" FROM "ScheduledMaintenanceState"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "isScheduledState" DESC, "order" ASC, "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_uuid)
    .fetch_optional(pool)
    .await
    .map_err(failed)?
    .ok_or_else(|| {
        PlatformError::BadData("This project has no scheduled state configured.".to_string())
    })?;

    let title = resolve_submission_title(
        sorted.target_fields.get("title"),
        settings,
        form,
        FORM_SCHEDULED_MAINTENANCE_TITLE_MAX_LENGTH,
    );
    let description = sorted
        .target_fields
        .get("description")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(String::from);

    let counter_row: Option<(i32, Option<String>)> = sqlx::query_as(
        r#"UPDATE "Project"
           SET "scheduledMaintenanceCounter" = CASE
               WHEN COALESCE("scheduledMaintenanceCounter", 0) = 0
                 AND "scheduledMaintenanceNumbersStartAt" IS NOT NULL
                 AND "scheduledMaintenanceNumbersStartAt" > 0
                   THEN "scheduledMaintenanceNumbersStartAt"
               ELSE COALESCE("scheduledMaintenanceCounter", 0) + 1
           END
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           RETURNING "scheduledMaintenanceCounter", "scheduledMaintenanceNumberPrefix""#,
    )
    .bind(project_uuid)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    let (sm_number, prefix) = counter_row.unwrap_or((1, None));
    let number_with_prefix = format_number_with_prefix(prefix.as_deref(), sm_number);
    let notif_status = if notify_subscribers {
        "Pending"
    } else {
        "Skipped"
    };

    let sm_uuid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance" (
               "_id", "projectId", "title", "description", "slug",
               "createdByUserId", "currentScheduledMaintenanceStateId",
               "startsAt", "endsAt",
               "shouldStatusPageSubscribersBeNotifiedOnEventCreated",
               "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing",
               "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded",
               "subscriberNotificationStatusOnEventScheduled",
               "customFields", "scheduledMaintenanceNumber",
               "scheduledMaintenanceNumberWithPrefix", "isVisibleOnStatusPage",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, $2, $3, $4, $5,
               NULL, $6,
               $7, $8,
               $9, $9, $9,
               $10,
               $11, $12,
               $13, $14,
               1, $15, NOW(), NOW()
           )"#,
    )
    .bind(sm_uuid)
    .bind(project_uuid)
    .bind(&title)
    .bind(&description)
    .bind(slug_of(&title, "scheduled-maintenance"))
    .bind(state_id)
    .bind(starts_at)
    .bind(ends_at)
    .bind(notify_subscribers)
    .bind(notif_status)
    .bind(Value::Object(sorted.custom_fields.clone()))
    .bind(sm_number)
    .bind(&number_with_prefix)
    .bind(is_visible)
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await
    .map_err(failed)?;

    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceStateTimeline" (
               "_id", "projectId", "scheduledMaintenanceId", "scheduledMaintenanceStateId",
               "shouldStatusPageSubscribersBeNotified", "subscriberNotificationStatus",
               "startsAt", "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, $5, $6, NOW(), 1, $7, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_uuid)
    .bind(sm_uuid)
    .bind(state_id)
    .bind(notify_subscribers)
    .bind(notif_status)
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await
    .map_err(failed)?;

    let all_monitors = merge_uuids(
        answer_uuids(sorted.target_fields.get("monitors")),
        target_setting_uuids(settings, "monitorIds"),
    );
    for mid in pg_filter_project_ids(pool, "Monitor", project_uuid, &all_monitors).await? {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceMonitor" ("scheduledMaintenanceId", "monitorId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(sm_uuid)
        .bind(mid)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    let all_pages = merge_uuids(
        answer_uuids(sorted.target_fields.get("statusPages")),
        target_setting_uuids(settings, "statusPageIds"),
    );
    for spid in pg_filter_project_ids(pool, "StatusPage", project_uuid, &all_pages).await? {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceStatusPage" ("scheduledMaintenanceId", "statusPageId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(sm_uuid)
        .bind(spid)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    let all_labels = merge_uuids(
        answer_uuids(sorted.target_fields.get("labels")),
        target_setting_uuids(settings, "labelIds"),
    );
    for lid in pg_filter_project_ids(pool, "Label", project_uuid, &all_labels).await? {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceLabel" ("scheduledMaintenanceId", "labelId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(sm_uuid)
        .bind(lid)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    for uid in pg_filter_project_owner_users(
        pool,
        project_uuid,
        &target_setting_uuids(settings, "ownerUserIds"),
    )
    .await?
    {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceOwnerUser" (
                   "_id", "projectId", "userId", "scheduledMaintenanceId",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, 1, $5, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_uuid)
        .bind(uid)
        .bind(sm_uuid)
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    for tid in pg_filter_project_ids(
        pool,
        "Team",
        project_uuid,
        &target_setting_uuids(settings, "ownerTeamIds"),
    )
    .await?
    {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceOwnerTeam" (
                   "_id", "projectId", "teamId", "scheduledMaintenanceId",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, 1, $5, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_uuid)
        .bind(tid)
        .bind(sm_uuid)
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    let note_uuid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceInternalNote" (
               "_id", "projectId", "scheduledMaintenanceId", "createdByUserId", "note",
               "postedAt", "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, NULL, $4, NOW(), 1, $5, NOW(), NOW())"#,
    )
    .bind(note_uuid)
    .bind(project_uuid)
    .bind(sm_uuid)
    .bind(note_body)
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await
    .map_err(failed)?;

    for file_id in &sorted.note_attachment_file_ids {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceInternalNoteFile" ("scheduledMaintenanceInternalNoteId", "fileId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(note_uuid)
        .bind(*file_id)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    Ok((sm_uuid, Some(number_with_prefix), title))
}

pub(super) async fn pg_create_alert(
    pool: &PgPool,
    project_uuid: Uuid,
    form: &FormRecord,
    sorted: &SortedFormAnswers,
    note_body: &str,
) -> Result<(Uuid, Option<String>, String), PlatformError> {
    let settings = form.target_settings.as_ref();
    let answered_sev = answer_uuids(sorted.target_fields.get("alertSeverityId"))
        .into_iter()
        .next();
    let settings_sev = match target_setting_uuid(settings, "alertSeverityId") {
        Some(sid) => pg_filter_project_ids(pool, "AlertSeverity", project_uuid, &[sid])
            .await?
            .into_iter()
            .next(),
        None => None,
    };
    let severity_id = answered_sev
        .or(settings_sev)
        .ok_or_else(|| PlatformError::BadData(FORM_NO_ALERT_SEVERITY_MESSAGE.to_string()))?;

    let state_id = sqlx::query_scalar::<_, Uuid>(
        r#"SELECT "_id" FROM "AlertState"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "isCreatedState" DESC, "order" ASC, "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_uuid)
    .fetch_optional(pool)
    .await
    .map_err(failed)?
    .ok_or_else(|| {
        PlatformError::BadData("This project has no alert state configured.".to_string())
    })?;

    let title = resolve_submission_title(
        sorted.target_fields.get("title"),
        settings,
        form,
        FORM_ALERT_TITLE_MAX_LENGTH,
    );
    let description = sorted
        .target_fields
        .get("description")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let monitor_id = answer_uuids(sorted.target_fields.get("monitor"))
        .into_iter()
        .next()
        .or_else(|| target_setting_uuid(settings, "monitorId"));
    let valid_monitor_id = match monitor_id {
        Some(mid) => pg_filter_project_ids(pool, "Monitor", project_uuid, &[mid])
            .await?
            .into_iter()
            .next(),
        None => None,
    };
    let impact_started_at = sorted
        .target_fields
        .get("impactStartedAt")
        .and_then(Value::as_str)
        .and_then(parse_datetime_answer);

    let counter_row: Option<(i32, Option<String>)> = sqlx::query_as(
        r#"UPDATE "Project"
           SET "alertCounter" = CASE
               WHEN COALESCE("alertCounter", 0) = 0
                 AND "alertNumbersStartAt" IS NOT NULL
                 AND "alertNumbersStartAt" > 0
                   THEN "alertNumbersStartAt"
               ELSE COALESCE("alertCounter", 0) + 1
           END
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           RETURNING "alertCounter", "alertNumberPrefix""#,
    )
    .bind(project_uuid)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    let (alert_number, prefix) = counter_row.unwrap_or((1, None));
    let number_with_prefix = format_number_with_prefix(prefix.as_deref(), alert_number);

    let alert_uuid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" (
               "_id", "projectId", "title", "description",
               "createdByUserId", "monitorId", "currentAlertStateId", "alertSeverityId",
               "customFields", "alertNumber", "alertNumberWithPrefix",
               "isPrivate", "impactStartedAt",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, $2, $3, $4,
               NULL, $5, $6, $7,
               $8, $9, $10,
               FALSE, $11,
               1, $12, NOW(), NOW()
           )"#,
    )
    .bind(alert_uuid)
    .bind(project_uuid)
    .bind(&title)
    .bind(&description)
    .bind(valid_monitor_id)
    .bind(state_id)
    .bind(severity_id)
    .bind(Value::Object(sorted.custom_fields.clone()))
    .bind(alert_number)
    .bind(&number_with_prefix)
    .bind(impact_started_at)
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await
    .map_err(failed)?;

    sqlx::query(
        r#"INSERT INTO "AlertStateTimeline" (
               "_id", "projectId", "alertId", "alertStateId",
               "startsAt", "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, NOW(), 1, $5, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_uuid)
    .bind(alert_uuid)
    .bind(state_id)
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await
    .map_err(failed)?;

    let all_labels = merge_uuids(
        answer_uuids(sorted.target_fields.get("labels")),
        target_setting_uuids(settings, "labelIds"),
    );
    for lid in pg_filter_project_ids(pool, "Label", project_uuid, &all_labels).await? {
        sqlx::query(
            r#"INSERT INTO "AlertLabel" ("alertId", "labelId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(alert_uuid)
        .bind(lid)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    for pid in pg_filter_project_ids(
        pool,
        "OnCallDutyPolicy",
        project_uuid,
        &target_setting_uuids(settings, "onCallDutyPolicyIds"),
    )
    .await?
    {
        sqlx::query(
            r#"INSERT INTO "AlertOnCallDutyPolicy" ("alertId", "onCallDutyPolicyId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(alert_uuid)
        .bind(pid)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    for uid in pg_filter_project_owner_users(
        pool,
        project_uuid,
        &target_setting_uuids(settings, "ownerUserIds"),
    )
    .await?
    {
        sqlx::query(
            r#"INSERT INTO "AlertOwnerUser" (
                   "_id", "projectId", "userId", "alertId",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, 1, $5, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_uuid)
        .bind(uid)
        .bind(alert_uuid)
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    for tid in pg_filter_project_ids(
        pool,
        "Team",
        project_uuid,
        &target_setting_uuids(settings, "ownerTeamIds"),
    )
    .await?
    {
        sqlx::query(
            r#"INSERT INTO "AlertOwnerTeam" (
                   "_id", "projectId", "teamId", "alertId",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, 1, $5, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_uuid)
        .bind(tid)
        .bind(alert_uuid)
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    let note_uuid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertInternalNote" (
               "_id", "projectId", "alertId", "createdByUserId", "note",
               "postedAt", "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, NULL, $4, NOW(), 1, $5, NOW(), NOW())"#,
    )
    .bind(note_uuid)
    .bind(project_uuid)
    .bind(alert_uuid)
    .bind(note_body)
    .bind(SYSTEM_ACTOR)
    .execute(pool)
    .await
    .map_err(failed)?;

    for file_id in &sorted.note_attachment_file_ids {
        sqlx::query(
            r#"INSERT INTO "AlertInternalNoteFile" ("alertInternalNoteId", "fileId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
        )
        .bind(note_uuid)
        .bind(*file_id)
        .execute(pool)
        .await
        .map_err(failed)?;
    }

    Ok((alert_uuid, Some(number_with_prefix), title))
}
