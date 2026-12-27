//! Target record creation (Incident, Scheduled Maintenance, Alert) from validated public form submissions.

use super::submission::{
    answer_uuids, format_number_with_prefix, merge_uuids, pg_filter_project_ids,
    pg_filter_project_owner_users, resolve_submission_title, slug_of, target_setting_bool,
    target_setting_uuid, target_setting_uuids, SortedFormAnswers,
};
use super::validation::parse_datetime_answer;
use super::*;
use crate::dashboards_integrations::map_db_error;
use crate::pg_store::{failed, id_of, SYSTEM_ACTOR};
use crate::state::FormRecord;
use crate::PlatformError;
use chrono::{DateTime, Utc};
use ou_db_pg::{find_table, CreateBy, InteractionProps, PgRow, PgService};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

fn insert_non_empty_stubs(data: &mut PgRow, field: &str, ids: &[Uuid]) {
    if !ids.is_empty() {
        let stubs: Vec<Value> = ids
            .iter()
            .map(|id| json!({ "_id": id.to_string() }))
            .collect();
        data.insert(field.to_string(), Value::Array(stubs));
    }
}

fn attach_owner_misc(
    create_by: &mut CreateBy,
    owner_users: &[Uuid],
    owner_teams: &[Uuid],
    notify_owners: bool,
) {
    if !owner_users.is_empty() {
        create_by.misc_data_props.insert(
            "ownerUsers".to_string(),
            Value::Array(owner_users.iter().map(|u| json!(u.to_string())).collect()),
        );
    }
    if !owner_teams.is_empty() {
        create_by.misc_data_props.insert(
            "ownerTeams".to_string(),
            Value::Array(owner_teams.iter().map(|t| json!(t.to_string())).collect()),
        );
    }
    if notify_owners && (!owner_users.is_empty() || !owner_teams.is_empty()) {
        create_by
            .misc_data_props
            .insert("notifyOwners".to_string(), Value::Bool(true));
    }
}

fn extract_created_target_info(
    created: &PgRow,
    prefix_col: &str,
    number_col: &str,
    fallback_title: &str,
) -> Result<(Uuid, Option<String>, String), PlatformError> {
    let id = created
        .get("_id")
        .and_then(Value::as_str)
        .and_then(id_of)
        .ok_or_else(|| {
            PlatformError::Internal(
                "The target record was created without an id, so its submission could not be linked to it."
                    .to_string(),
            )
        })?;
    let reference = created
        .get(prefix_col)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            created
                .get(number_col)
                .and_then(Value::as_i64)
                .map(|n| format!("#{n}"))
        });
    let title = created
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_title)
        .to_string();
    Ok((id, reference, title))
}

/// Inputs for [`pg_create_target_internal_note`].
pub(crate) struct TargetInternalNoteInput<'a> {
    pub(crate) table_name: &'a str,
    pub(crate) fk_column: &'a str,
    pub(crate) join_table: &'a str,
    pub(crate) join_fk_column: &'a str,
    pub(crate) project_uuid: Uuid,
    pub(crate) target_uuid: Uuid,
    pub(crate) note_body: &'a str,
    pub(crate) attachment_file_ids: &'a [Uuid],
    pub(crate) props: InteractionProps,
}

/// Creates a private internal note on an `Incident`, `Alert`, or `ScheduledMaintenance`
/// through `PgService::create_with` (so internal-note hooks execute), falling back to raw SQL
/// only when no hooked `PgService` is attached.
pub(crate) async fn pg_create_target_internal_note(
    pool: &PgPool,
    service: Option<&PgService>,
    input: TargetInternalNoteInput<'_>,
) -> Result<Uuid, PlatformError> {
    let TargetInternalNoteInput {
        table_name,
        fk_column,
        join_table,
        join_fk_column,
        project_uuid,
        target_uuid,
        note_body,
        attachment_file_ids,
        props,
    } = input;
    if let Some(pg_service) = service {
        let note_table = find_table(table_name)
            .ok_or_else(|| PlatformError::Internal(format!("Unknown table: {table_name}")))?;
        let mut data = PgRow::new();
        data.insert("projectId".to_string(), json!(project_uuid.to_string()));
        data.insert(fk_column.to_string(), json!(target_uuid.to_string()));
        data.insert("note".to_string(), json!(note_body));
        data.insert("postedAt".to_string(), json!(Utc::now().to_rfc3339()));
        insert_non_empty_stubs(&mut data, "attachments", attachment_file_ids);
        let created = pg_service
            .create_with(note_table, CreateBy::new(data, props))
            .await
            .map_err(map_db_error)?;
        let note_uuid = created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .and_then(id_of)
            .unwrap_or_else(Uuid::new_v4);
        return Ok(note_uuid);
    }

    let note_uuid = Uuid::new_v4();
    let created_by = props.user_id.as_deref().and_then(id_of);
    let insert_sql = format!(
        r#"INSERT INTO "{table_name}" (
               "_id", "projectId", "{fk_column}", "createdByUserId", "note",
               "postedAt", "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, $5, NOW(), 1, $6, NOW(), NOW())"#
    );
    sqlx::query(sqlx::AssertSqlSafe(insert_sql.as_str()))
        .bind(note_uuid)
        .bind(project_uuid)
        .bind(target_uuid)
        .bind(created_by)
        .bind(note_body)
        .bind(SYSTEM_ACTOR)
        .execute(pool)
        .await
        .map_err(failed)?;

    let attach_sql = format!(
        r#"INSERT INTO "{join_table}" ("{join_fk_column}", "fileId")
           VALUES ($1, $2) ON CONFLICT DO NOTHING"#
    );
    for file_id in attachment_file_ids {
        sqlx::query(sqlx::AssertSqlSafe(attach_sql.as_str()))
            .bind(note_uuid)
            .bind(*file_id)
            .execute(pool)
            .await
            .map_err(failed)?;
    }

    Ok(note_uuid)
}

/// Leaves a submission's private note on the record it created (`FormService.addSubmissionNote`).
/// Best-effort: the record stands without its note, and its submitter must not be told to send the
/// same submission again.
async fn leave_submission_note(
    pool: &PgPool,
    service: &PgService,
    input: TargetInternalNoteInput<'_>,
) {
    let (table, record_id) = (input.table_name, input.target_uuid);
    if let Err(error) = pg_create_target_internal_note(pool, Some(service), input).await {
        tracing::error!(
            %table,
            %record_id,
            %error,
            "Could not write the private note of a form's submission. The record it created stands."
        );
    }
}

struct IncidentServiceCreate<'a> {
    project_uuid: Uuid,
    settings: Option<&'a Value>,
    sorted: &'a SortedFormAnswers,
    tpl: &'a IncidentTemplateDefaults,
    lists: &'a IncidentLists,
    title: &'a str,
    description: Option<&'a str>,
    state_id: Uuid,
    severity_id: Uuid,
    valid_change_monitor_status: Option<Uuid>,
    impact_started_at: Option<DateTime<Utc>>,
    merged_custom_fields: Map<String, Value>,
    final_status_pages: &'a [Uuid],
    is_scoped_to_status_pages: bool,
    note_body: &'a str,
}

async fn pg_create_incident_via_service(
    pool: &PgPool,
    pg_service: &PgService,
    input: IncidentServiceCreate<'_>,
) -> Result<(Uuid, Option<String>, String), PlatformError> {
    let IncidentServiceCreate {
        project_uuid,
        settings,
        sorted,
        tpl,
        lists,
        title,
        description,
        state_id,
        severity_id,
        valid_change_monitor_status,
        impact_started_at,
        merged_custom_fields,
        final_status_pages,
        is_scoped_to_status_pages,
        note_body,
    } = input;
    let incident_table = find_table("Incident")
        .ok_or_else(|| PlatformError::Internal("Unknown table: Incident".to_string()))?;
    let hosts = pg_filter_project_ids(pool, "Host", project_uuid, &tpl.host_ids).await?;
    let k8s = pg_filter_project_ids(pool, "KubernetesCluster", project_uuid, &tpl.k8s_ids).await?;
    let docker = pg_filter_project_ids(pool, "DockerHost", project_uuid, &tpl.docker_ids).await?;
    let podman = pg_filter_project_ids(pool, "PodmanHost", project_uuid, &tpl.podman_ids).await?;
    let services = pg_filter_project_ids(pool, "Service", project_uuid, &tpl.service_ids).await?;
    let owner_users = pg_filter_project_owner_users(
        pool,
        project_uuid,
        &merge_uuids(
            target_setting_uuids(settings, "ownerUserIds"),
            tpl.owner_users.clone(),
        ),
    )
    .await?;
    let owner_teams = pg_filter_project_ids(
        pool,
        "Team",
        project_uuid,
        &merge_uuids(
            target_setting_uuids(settings, "ownerTeamIds"),
            tpl.owner_teams.clone(),
        ),
    )
    .await?;

    let mut data = PgRow::new();
    data.insert("projectId".to_string(), json!(project_uuid.to_string()));
    data.insert("title".to_string(), json!(title));
    data.insert("slug".to_string(), json!(slug_of(title, "incident")));
    if let Some(desc) = description {
        data.insert("description".to_string(), json!(desc));
    }
    data.insert(
        "currentIncidentStateId".to_string(),
        json!(state_id.to_string()),
    );
    data.insert(
        "incidentSeverityId".to_string(),
        json!(severity_id.to_string()),
    );
    if let Some(ms) = valid_change_monitor_status {
        data.insert("changeMonitorStatusToId".to_string(), json!(ms.to_string()));
    }
    if let Some(tid) = tpl.template_id {
        data.insert(
            "createdIncidentTemplateId".to_string(),
            json!(tid.to_string()),
        );
    }
    if let Some(ts) = impact_started_at {
        data.insert("impactStartedAt".to_string(), json!(ts.to_rfc3339()));
    }
    data.insert(
        "customFields".to_string(),
        Value::Object(merged_custom_fields),
    );
    data.insert("isVisibleOnStatusPage".to_string(), json!(false));
    data.insert(
        "isScopedToStatusPages".to_string(),
        json!(is_scoped_to_status_pages),
    );
    data.insert(
        "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated".to_string(),
        json!(false),
    );
    data.insert(
        "subscriberNotificationStatusOnIncidentCreated".to_string(),
        json!("Skipped"),
    );
    data.insert("isPrivate".to_string(), json!(false));
    data.insert("declaredAt".to_string(), json!(Utc::now().to_rfc3339()));
    insert_non_empty_stubs(&mut data, "monitors", &lists.monitors);
    insert_non_empty_stubs(&mut data, "labels", &lists.labels);
    insert_non_empty_stubs(&mut data, "onCallDutyPolicies", &lists.policies);
    insert_non_empty_stubs(&mut data, "statusPages", final_status_pages);
    insert_non_empty_stubs(&mut data, "hosts", &hosts);
    insert_non_empty_stubs(&mut data, "kubernetesClusters", &k8s);
    insert_non_empty_stubs(&mut data, "dockerHosts", &docker);
    insert_non_empty_stubs(&mut data, "podmanHosts", &podman);
    insert_non_empty_stubs(&mut data, "services", &services);

    let mut create_by = CreateBy::new(data, InteractionProps::root());
    attach_owner_misc(&mut create_by, &owner_users, &owner_teams, true);
    let created = pg_service
        .create_with(incident_table, create_by)
        .await
        .map_err(map_db_error)?;
    let (incident_uuid, reference, created_title) = extract_created_target_info(
        &created.record,
        "incidentNumberWithPrefix",
        "incidentNumber",
        title,
    )?;
    leave_submission_note(
        pool,
        pg_service,
        TargetInternalNoteInput {
            table_name: "IncidentInternalNote",
            fk_column: "incidentId",
            join_table: "IncidentInternalNoteFile",
            join_fk_column: "incidentInternalNoteId",
            project_uuid,
            target_uuid: incident_uuid,
            note_body,
            attachment_file_ids: &sorted.note_attachment_file_ids,
            props: InteractionProps::root(),
        },
    )
    .await;
    Ok((incident_uuid, reference, created_title))
}

struct MaintenanceServiceCreate<'a> {
    project_uuid: Uuid,
    settings: Option<&'a Value>,
    sorted: &'a SortedFormAnswers,
    title: &'a str,
    description: Option<&'a str>,
    state_id: Uuid,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
    is_visible: bool,
    notify_subscribers: bool,
    notif_status: &'a str,
    note_body: &'a str,
}

async fn pg_create_scheduled_maintenance_via_service(
    pool: &PgPool,
    pg_service: &PgService,
    input: MaintenanceServiceCreate<'_>,
) -> Result<(Uuid, Option<String>, String), PlatformError> {
    let MaintenanceServiceCreate {
        project_uuid,
        settings,
        sorted,
        title,
        description,
        state_id,
        starts_at,
        ends_at,
        is_visible,
        notify_subscribers,
        notif_status,
        note_body,
    } = input;
    let sm_table = find_table("ScheduledMaintenance").ok_or_else(|| {
        PlatformError::Internal("Unknown table: ScheduledMaintenance".to_string())
    })?;
    let all_monitors = merge_uuids(
        answer_uuids(sorted.target_fields.get("monitors")),
        target_setting_uuids(settings, "monitorIds"),
    );
    let monitors = pg_filter_project_ids(pool, "Monitor", project_uuid, &all_monitors).await?;
    let all_pages = merge_uuids(
        answer_uuids(sorted.target_fields.get("statusPages")),
        target_setting_uuids(settings, "statusPageIds"),
    );
    let pages = pg_filter_project_ids(pool, "StatusPage", project_uuid, &all_pages).await?;
    let all_labels = merge_uuids(
        answer_uuids(sorted.target_fields.get("labels")),
        target_setting_uuids(settings, "labelIds"),
    );
    let labels = pg_filter_project_ids(pool, "Label", project_uuid, &all_labels).await?;
    let owner_users = pg_filter_project_owner_users(
        pool,
        project_uuid,
        &target_setting_uuids(settings, "ownerUserIds"),
    )
    .await?;
    let owner_teams = pg_filter_project_ids(
        pool,
        "Team",
        project_uuid,
        &target_setting_uuids(settings, "ownerTeamIds"),
    )
    .await?;

    let mut data = PgRow::new();
    data.insert("projectId".to_string(), json!(project_uuid.to_string()));
    data.insert("title".to_string(), json!(title));
    data.insert(
        "slug".to_string(),
        json!(slug_of(title, "scheduled-maintenance")),
    );
    if let Some(desc) = description {
        data.insert("description".to_string(), json!(desc));
    }
    data.insert(
        "currentScheduledMaintenanceStateId".to_string(),
        json!(state_id.to_string()),
    );
    data.insert("startsAt".to_string(), json!(starts_at.to_rfc3339()));
    data.insert("endsAt".to_string(), json!(ends_at.to_rfc3339()));
    data.insert(
        "shouldStatusPageSubscribersBeNotifiedOnEventCreated".to_string(),
        json!(notify_subscribers),
    );
    data.insert(
        "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToOngoing".to_string(),
        json!(notify_subscribers),
    );
    data.insert(
        "shouldStatusPageSubscribersBeNotifiedWhenEventChangedToEnded".to_string(),
        json!(notify_subscribers),
    );
    data.insert(
        "subscriberNotificationStatusOnEventScheduled".to_string(),
        json!(notif_status),
    );
    data.insert(
        "customFields".to_string(),
        Value::Object(sorted.custom_fields.clone()),
    );
    data.insert("isVisibleOnStatusPage".to_string(), json!(is_visible));
    insert_non_empty_stubs(&mut data, "monitors", &monitors);
    insert_non_empty_stubs(&mut data, "statusPages", &pages);
    insert_non_empty_stubs(&mut data, "labels", &labels);

    let mut create_by = CreateBy::new(data, InteractionProps::root());
    attach_owner_misc(&mut create_by, &owner_users, &owner_teams, false);
    let created = pg_service
        .create_with(sm_table, create_by)
        .await
        .map_err(map_db_error)?;
    let (sm_uuid, reference, created_title) = extract_created_target_info(
        &created.record,
        "scheduledMaintenanceNumberWithPrefix",
        "scheduledMaintenanceNumber",
        title,
    )?;
    leave_submission_note(
        pool,
        pg_service,
        TargetInternalNoteInput {
            table_name: "ScheduledMaintenanceInternalNote",
            fk_column: "scheduledMaintenanceId",
            join_table: "ScheduledMaintenanceInternalNoteFile",
            join_fk_column: "scheduledMaintenanceInternalNoteId",
            project_uuid,
            target_uuid: sm_uuid,
            note_body,
            attachment_file_ids: &sorted.note_attachment_file_ids,
            props: InteractionProps::root(),
        },
    )
    .await;
    Ok((sm_uuid, reference, created_title))
}

struct AlertServiceCreate<'a> {
    project_uuid: Uuid,
    settings: Option<&'a Value>,
    sorted: &'a SortedFormAnswers,
    title: &'a str,
    description: Option<&'a str>,
    valid_monitor_id: Option<Uuid>,
    state_id: Uuid,
    severity_id: Uuid,
    impact_started_at: Option<DateTime<Utc>>,
    note_body: &'a str,
}

async fn pg_create_alert_via_service(
    pool: &PgPool,
    pg_service: &PgService,
    input: AlertServiceCreate<'_>,
) -> Result<(Uuid, Option<String>, String), PlatformError> {
    let AlertServiceCreate {
        project_uuid,
        settings,
        sorted,
        title,
        description,
        valid_monitor_id,
        state_id,
        severity_id,
        impact_started_at,
        note_body,
    } = input;
    let alert_table = find_table("Alert")
        .ok_or_else(|| PlatformError::Internal("Unknown table: Alert".to_string()))?;
    let all_labels = merge_uuids(
        answer_uuids(sorted.target_fields.get("labels")),
        target_setting_uuids(settings, "labelIds"),
    );
    let labels = pg_filter_project_ids(pool, "Label", project_uuid, &all_labels).await?;
    let policies = pg_filter_project_ids(
        pool,
        "OnCallDutyPolicy",
        project_uuid,
        &target_setting_uuids(settings, "onCallDutyPolicyIds"),
    )
    .await?;
    let owner_users = pg_filter_project_owner_users(
        pool,
        project_uuid,
        &target_setting_uuids(settings, "ownerUserIds"),
    )
    .await?;
    let owner_teams = pg_filter_project_ids(
        pool,
        "Team",
        project_uuid,
        &target_setting_uuids(settings, "ownerTeamIds"),
    )
    .await?;

    let mut data = PgRow::new();
    data.insert("projectId".to_string(), json!(project_uuid.to_string()));
    data.insert("title".to_string(), json!(title));
    if let Some(desc) = description {
        data.insert("description".to_string(), json!(desc));
    }
    if let Some(mid) = valid_monitor_id {
        data.insert("monitorId".to_string(), json!(mid.to_string()));
    }
    data.insert(
        "currentAlertStateId".to_string(),
        json!(state_id.to_string()),
    );
    data.insert(
        "alertSeverityId".to_string(),
        json!(severity_id.to_string()),
    );
    data.insert(
        "customFields".to_string(),
        Value::Object(sorted.custom_fields.clone()),
    );
    data.insert("isPrivate".to_string(), json!(false));
    if let Some(ts) = impact_started_at {
        data.insert("impactStartedAt".to_string(), json!(ts.to_rfc3339()));
    }
    insert_non_empty_stubs(&mut data, "labels", &labels);
    insert_non_empty_stubs(&mut data, "onCallDutyPolicies", &policies);

    let mut create_by = CreateBy::new(data, InteractionProps::root());
    attach_owner_misc(&mut create_by, &owner_users, &owner_teams, false);
    let created = pg_service
        .create_with(alert_table, create_by)
        .await
        .map_err(map_db_error)?;
    let (alert_uuid, reference, created_title) = extract_created_target_info(
        &created.record,
        "alertNumberWithPrefix",
        "alertNumber",
        title,
    )?;
    leave_submission_note(
        pool,
        pg_service,
        TargetInternalNoteInput {
            table_name: "AlertInternalNote",
            fk_column: "alertId",
            join_table: "AlertInternalNoteFile",
            join_fk_column: "alertInternalNoteId",
            project_uuid,
            target_uuid: alert_uuid,
            note_body,
            attachment_file_ids: &sorted.note_attachment_file_ids,
            props: InteractionProps::root(),
        },
    )
    .await;
    Ok((alert_uuid, reference, created_title))
}

/// Refuses a submission whose incident or alert would have no severity. This is asked before the
/// submission counts against the form's hourly allowance and before its files are stored (Node's
/// `prepare`), so that the form takes reports from the moment its team has set a severity.
pub(crate) async fn check_target_severity(
    pool: Option<&PgPool>,
    form: &FormRecord,
    sorted: &SortedFormAnswers,
) -> Result<(), PlatformError> {
    let (Some(pool), Some(project_uuid)) = (pool, id_of(&form.project_id)) else {
        return Ok(());
    };
    match FormTargetType::from_stored(&form.target_type) {
        FormTargetType::Incident => {
            incident_severity(pool, project_uuid, form, sorted).await?;
        }
        FormTargetType::Alert => {
            alert_severity(pool, project_uuid, form, sorted).await?;
        }
        FormTargetType::ScheduledMaintenance => {}
    }
    Ok(())
}

/// The severity of a submission's incident: the one its submitter chose, the one the form's
/// settings name, or that of the form's incident template.
async fn incident_severity(
    pool: &PgPool,
    project_uuid: Uuid,
    form: &FormRecord,
    sorted: &SortedFormAnswers,
) -> Result<Uuid, PlatformError> {
    if let Some(chosen) = answer_uuids(sorted.target_fields.get("incidentSeverityId")).first() {
        return Ok(*chosen);
    }
    let settings = form.target_settings.as_ref();
    let mut named = Vec::from_iter(target_setting_uuid(settings, "incidentSeverityId"));
    if let Some(template) = target_setting_uuid(settings, "incidentTemplateId") {
        let of_template = sqlx::query_scalar::<_, Option<Uuid>>(
            r#"SELECT "incidentSeverityId" FROM "IncidentTemplate"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(template)
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
        .map_err(failed)?;
        named.extend(of_template.flatten());
    }
    pg_filter_project_ids(pool, "IncidentSeverity", project_uuid, &named)
        .await?
        .first()
        .copied()
        .ok_or_else(|| PlatformError::BadData(FORM_NO_SEVERITY_MESSAGE.to_string()))
}

/// The severity of a submission's alert: the one its submitter chose, or the one the form's
/// settings name.
async fn alert_severity(
    pool: &PgPool,
    project_uuid: Uuid,
    form: &FormRecord,
    sorted: &SortedFormAnswers,
) -> Result<Uuid, PlatformError> {
    if let Some(chosen) = answer_uuids(sorted.target_fields.get("alertSeverityId")).first() {
        return Ok(*chosen);
    }
    let settings = form.target_settings.as_ref();
    let named = Vec::from_iter(target_setting_uuid(settings, "alertSeverityId"));
    pg_filter_project_ids(pool, "AlertSeverity", project_uuid, &named)
        .await?
        .first()
        .copied()
        .ok_or_else(|| PlatformError::BadData(FORM_NO_ALERT_SEVERITY_MESSAGE.to_string()))
}

#[derive(Default)]
struct IncidentTemplateDefaults {
    template_id: Option<Uuid>,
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
        r#"SELECT "initialIncidentStateId", "changeMonitorStatusToId",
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

/// What a form's incident is declared with: its monitors, its labels, and the on-call policies it
/// runs.
struct IncidentLists {
    monitors: Vec<Uuid>,
    labels: Vec<Uuid>,
    policies: Vec<Uuid>,
}

/// The lists of a form's incident: what its submitter chose and what the form names, or, in a
/// list where the project has none of that any more, what the form's incident template names
/// (`IncidentFormTarget.prepare`, and the template branch of `IncidentService`).
async fn load_incident_lists(
    pool: &PgPool,
    project_uuid: Uuid,
    settings: Option<&Value>,
    sorted: &SortedFormAnswers,
    tpl: &IncidentTemplateDefaults,
) -> Result<IncidentLists, PlatformError> {
    let monitors = merge_uuids(
        answer_uuids(sorted.target_fields.get("monitors")),
        target_setting_uuids(settings, "monitorIds"),
    );
    let labels = merge_uuids(
        answer_uuids(sorted.target_fields.get("labels")),
        target_setting_uuids(settings, "labelIds"),
    );
    let policies = target_setting_uuids(settings, "onCallDutyPolicyIds");
    Ok(IncidentLists {
        monitors: own_or_of_template(pool, project_uuid, "Monitor", &monitors, &tpl.monitor_ids)
            .await?,
        labels: own_or_of_template(pool, project_uuid, "Label", &labels, &tpl.label_ids).await?,
        policies: own_or_of_template(
            pool,
            project_uuid,
            "OnCallDutyPolicy",
            &policies,
            &tpl.policy_ids,
        )
        .await?,
    })
}

/// Those of a form's `own` rows of `table` that the project still has, and when none is left
/// those of its template's.
async fn own_or_of_template(
    pool: &PgPool,
    project_uuid: Uuid,
    table: &str,
    own: &[Uuid],
    of_template: &[Uuid],
) -> Result<Vec<Uuid>, PlatformError> {
    let own = pg_filter_project_ids(pool, table, project_uuid, own).await?;
    if !own.is_empty() {
        return Ok(own);
    }
    pg_filter_project_ids(pool, table, project_uuid, of_template).await
}

async fn pg_attach_incident_relations(
    pool: &PgPool,
    project_uuid: Uuid,
    incident_uuid: Uuid,
    settings: Option<&Value>,
    tpl: &IncidentTemplateDefaults,
    lists: &IncidentLists,
    final_status_pages: &[Uuid],
) -> Result<(), PlatformError> {
    for &lid in &lists.labels {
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
    for &mid in &lists.monitors {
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
    for &pid in &lists.policies {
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
    service: Option<&PgService>,
    project_uuid: Uuid,
    form: &FormRecord,
    sorted: &SortedFormAnswers,
    note_body: &str,
) -> Result<(Uuid, Option<String>, String), PlatformError> {
    let settings = form.target_settings.as_ref();
    let tpl = load_incident_template_defaults(pool, project_uuid, settings).await?;

    let severity_id = incident_severity(pool, project_uuid, form, sorted).await?;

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
    let lists = load_incident_lists(pool, project_uuid, settings, sorted, &tpl).await?;

    if let Some(pg_service) = service {
        return pg_create_incident_via_service(
            pool,
            pg_service,
            IncidentServiceCreate {
                project_uuid,
                settings,
                sorted,
                tpl: &tpl,
                lists: &lists,
                title: &title,
                description: description.as_deref(),
                state_id,
                severity_id,
                valid_change_monitor_status,
                impact_started_at,
                merged_custom_fields,
                final_status_pages: &final_status_pages,
                is_scoped_to_status_pages,
                note_body,
            },
        )
        .await;
    }

    // Atomically take next incident number (fallback when no hooked PgService is wired).
    let counter_row = take_next_form_number(pool, project_uuid, FormCounterKind::Incident).await?;
    let (incident_number, prefix) = counter_row.unwrap_or((1, None));
    let number_with_prefix = format_number_with_prefix(prefix.as_deref(), incident_number);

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
        &tpl,
        &lists,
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
    service: Option<&PgService>,
    project_uuid: Uuid,
    form: &FormRecord,
    sorted: &SortedFormAnswers,
    (starts_at, ends_at): (DateTime<Utc>, DateTime<Utc>),
    note_body: &str,
) -> Result<(Uuid, Option<String>, String), PlatformError> {
    let settings = form.target_settings.as_ref();
    let is_visible = target_setting_bool(settings, "isVisibleOnStatusPage")
        || target_setting_bool(settings, "showOnStatusPages");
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
    let notif_status = if notify_subscribers {
        "Pending"
    } else {
        "Skipped"
    };

    if let Some(pg_service) = service {
        return pg_create_scheduled_maintenance_via_service(
            pool,
            pg_service,
            MaintenanceServiceCreate {
                project_uuid,
                settings,
                sorted,
                title: &title,
                description: description.as_deref(),
                state_id,
                starts_at,
                ends_at,
                is_visible,
                notify_subscribers,
                notif_status,
                note_body,
            },
        )
        .await;
    }

    let counter_row =
        take_next_form_number(pool, project_uuid, FormCounterKind::ScheduledMaintenance).await?;
    let (sm_number, prefix) = counter_row.unwrap_or((1, None));
    let number_with_prefix = format_number_with_prefix(prefix.as_deref(), sm_number);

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
    service: Option<&PgService>,
    project_uuid: Uuid,
    form: &FormRecord,
    sorted: &SortedFormAnswers,
    note_body: &str,
) -> Result<(Uuid, Option<String>, String), PlatformError> {
    let settings = form.target_settings.as_ref();
    let severity_id = alert_severity(pool, project_uuid, form, sorted).await?;

    let settings_state = match target_setting_uuid(settings, "alertStateId") {
        Some(st) => pg_filter_project_ids(pool, "AlertState", project_uuid, &[st])
            .await?
            .into_iter()
            .next(),
        None => None,
    };
    let state_id = match settings_state {
        Some(st) => st,
        None => sqlx::query_scalar::<_, Uuid>(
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
        })?,
    };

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

    if let Some(pg_service) = service {
        return pg_create_alert_via_service(
            pool,
            pg_service,
            AlertServiceCreate {
                project_uuid,
                settings,
                sorted,
                title: &title,
                description: description.as_deref(),
                valid_monitor_id,
                state_id,
                severity_id,
                impact_started_at,
                note_body,
            },
        )
        .await;
    }

    let counter_row = take_next_form_number(pool, project_uuid, FormCounterKind::Alert).await?;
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

#[derive(Debug, Clone, Copy)]
enum FormCounterKind {
    Incident,
    ScheduledMaintenance,
    Alert,
}

/// Atomically takes a project's next record number for a public-form fallback write, moving the
/// counter to `GREATEST(COALESCE(counter, 0) + 1, COALESCE(startAt, 0))` (`ProjectService.takeNextNumber`).
async fn take_next_form_number(
    pool: &PgPool,
    project_uuid: Uuid,
    kind: FormCounterKind,
) -> Result<Option<(i32, Option<String>)>, PlatformError> {
    let sql = match kind {
        FormCounterKind::Incident => {
            r#"UPDATE "Project"
               SET "incidentCounter" = GREATEST(
                   COALESCE("incidentCounter", 0) + 1,
                   COALESCE("incidentNumbersStartAt", 0)
               )
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               RETURNING "incidentCounter", "incidentNumberPrefix""#
        }
        FormCounterKind::ScheduledMaintenance => {
            r#"UPDATE "Project"
               SET "scheduledMaintenanceCounter" = GREATEST(
                   COALESCE("scheduledMaintenanceCounter", 0) + 1,
                   COALESCE("scheduledMaintenanceNumbersStartAt", 0)
               )
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               RETURNING "scheduledMaintenanceCounter", "scheduledMaintenanceNumberPrefix""#
        }
        FormCounterKind::Alert => {
            r#"UPDATE "Project"
               SET "alertCounter" = GREATEST(
                   COALESCE("alertCounter", 0) + 1,
                   COALESCE("alertNumbersStartAt", 0)
               )
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               RETURNING "alertCounter", "alertNumberPrefix""#
        }
    };
    sqlx::query_as(sql)
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
        .map_err(failed)
}

#[cfg(test)]
mod counter_tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn public_form_fallback_counters_respect_raised_start_at() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" (
                   "_id", "version", "name", "slug",
                   "incidentCounter", "incidentNumbersStartAt", "incidentNumberPrefix",
                   "scheduledMaintenanceCounter", "scheduledMaintenanceNumbersStartAt", "scheduledMaintenanceNumberPrefix",
                   "alertCounter", "alertNumbersStartAt", "alertNumberPrefix"
               ) VALUES ($1, 1, 'Acme', 'acme-form-num', 5, 1000, 'INC-', 3, 2000, 'SM-', 7, 3000, 'ALT-')"#,
        )
        .bind(project_id)
        .execute(&pool)
        .await?;

        assert_eq!(
            take_next_form_number(&pool, project_id, FormCounterKind::Incident).await?,
            Some((1000, Some("INC-".to_string())))
        );
        assert_eq!(
            take_next_form_number(&pool, project_id, FormCounterKind::Incident).await?,
            Some((1001, Some("INC-".to_string())))
        );
        assert_eq!(
            take_next_form_number(&pool, project_id, FormCounterKind::ScheduledMaintenance).await?,
            Some((2000, Some("SM-".to_string())))
        );
        assert_eq!(
            take_next_form_number(&pool, project_id, FormCounterKind::Alert).await?,
            Some((3000, Some("ALT-".to_string())))
        );
        Ok(())
    }
}
