//! Asynchronous project setting and policy validation guards.

use ou_config::EnvSource;

use super::*;
use ou_db_pg::typed_values::{email, phone};
use ou_model_hooks::global_config::CALL_VOICE_VALUES;
use ou_telemetry::budget_ceiling::refuse_shares_above_project;
use ou_telemetry::retention_limits::RetentionMaximum;
use ou_telemetry::validation::TelemetryValidationError;

/// Whether projects choose the voice of their calls through the server's Twilio account
/// (`GlobalConfigService.canProjectsChooseCallVoice`): as this process's variables say, else as
/// `saved` in the Admin Dashboard.
pub(crate) fn projects_choose_call_voice(saved: Option<bool>, billing_enabled: bool) -> bool {
    let env = EnvSource::from_os_pairs(std::env::vars_os());
    ou_notifications::telephony_config::projects_choose_call_voice(&env, saved, billing_enabled)
}

/// What the Admin Dashboard says of it.
async fn saved_choice_of_call_voices(service: &PgService) -> Result<Option<bool>, DbError> {
    let column = "letProjectsChooseCallVoice";
    let Some(table) = find_table("GlobalConfig") else {
        return Ok(None);
    };
    let select = Map::from_iter([(column.to_string(), Value::Bool(true))]);
    let props = root_no_hooks();
    let found = service
        .find_one_by_id(table, Uuid::nil(), Some(&select), &props)
        .await?;
    let saved = found.as_ref().and_then(|row| row.get(column));
    Ok(saved.and_then(Value::as_bool))
}

/// Validates and normalizes `Project.callVoice` (including the server's
/// `letProjectsChooseCallVoice` switch and Cloud restriction).
pub async fn apply_call_voice_rules(
    service: &PgService,
    data: &mut PgRow,
    props: &InteractionProps,
    billing_enabled: bool,
) -> Result<(), DbError> {
    let Some(raw) = data.get("callVoice").cloned() else {
        return Ok(());
    };
    if raw.is_null() {
        return Ok(());
    }
    let Some(text) = raw.as_str() else {
        let display: String = raw.to_string().chars().take(100).collect();
        return Err(DbError::BadData(format!(
            "The call voice \"{display}\" is not one OneUptime offers. Choose one of {}, or leave it empty for your Twilio account's default voice.",
            CALL_VOICE_VALUES.join(", ")
        )));
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        data.insert("callVoice".to_string(), Value::Null);
        return Ok(());
    }
    if !CALL_VOICE_VALUES.contains(&trimmed) {
        let display: String = trimmed.chars().take(100).collect();
        return Err(DbError::BadData(format!(
            "The call voice \"{display}\" is not one OneUptime offers. Choose one of {}, or leave it empty for your Twilio account's default voice.",
            CALL_VOICE_VALUES.join(", ")
        )));
    }
    if !props.is_root {
        if billing_enabled {
            return Err(DbError::BadData(
                PROJECT_CALL_VOICE_NOT_ON_CLOUD_MESSAGE.to_string(),
            ));
        }
        let saved = saved_choice_of_call_voices(service).await?;
        if !projects_choose_call_voice(saved, billing_enabled) {
            return Err(DbError::BadData(
                PROJECT_CALL_VOICE_NOT_OFFERED_MESSAGE.to_string(),
            ));
        }
    }
    data.insert("callVoice".to_string(), Value::String(trimmed.to_string()));
    Ok(())
}

/// What somebody who is not a master admin is told when the server lets only its admins create
/// projects (`ProjectService.onBeforeCreate`, `disableUserProjectCreation`).
pub const PROJECT_CREATION_RESTRICTED_MESSAGE: &str = "Project creation is restricted to admin users only on this OneUptime Server. Please contact your server admin.";

/// Checks creator existence, `GlobalConfig.disableUserProjectCreation`,
/// duplicate project name for the creator, and copies creator contact &
/// attribution fields onto `data` (`ProjectService.onBeforeCreate`).
pub async fn apply_creator_checks_and_contact(
    service: &PgService,
    project_table: &'static PgTableDescriptor,
    data: &mut PgRow,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let raw_name = data
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let Some(project_name) = raw_name else {
        return Err(DbError::BadData("Give the project a name.".to_string()));
    };

    let creator_id = if !props.is_root {
        let uid = props
            .user_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                DbError::NotAuthorized("You must be signed in to create a project.".to_string())
            })?
            .to_string();
        data.insert("createdByUserId".to_string(), Value::String(uid.clone()));
        Some(uid)
    } else {
        props
            .user_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                data.get("createdByUserId")
                    .and_then(ou_db_pg::relation_id::read)
            })
    };

    let Some(creator_id) = creator_id else {
        return Ok(());
    };

    if let (Some(user_table), Ok(creator_uuid)) =
        (find_table("User"), Uuid::parse_str(creator_id.trim()))
    {
        let mut uselect = Map::from_iter([
            ("name".to_string(), Value::Bool(true)),
            ("email".to_string(), Value::Bool(true)),
            ("isMasterAdmin".to_string(), Value::Bool(true)),
            ("companyPhoneNumber".to_string(), Value::Bool(true)),
            ("companyName".to_string(), Value::Bool(true)),
        ]);
        for &col in UTM_AND_ATTRIBUTION_COLUMNS {
            uselect.insert(col.to_string(), Value::Bool(true));
        }
        let user_row = service
            .find_one_by_id(user_table, creator_uuid, Some(&uselect), &root_no_hooks())
            .await?;

        if user_row.is_none() && !props.is_root {
            return Err(DbError::BadData("User not found.".to_string()));
        }

        if let Some(user) = user_row {
            let is_master_admin = user
                .get("isMasterAdmin")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !props.is_root && !is_master_admin {
                if let Some(gc_table) = find_table("GlobalConfig") {
                    let sel = Map::from_iter([(
                        "disableUserProjectCreation".to_string(),
                        Value::Bool(true),
                    )]);
                    // A setting that cannot be read refuses the create, as Node's read did: a
                    // server closed to new projects never opens because its database stalled.
                    // No settings row at all is the default, which lets people create projects.
                    let found = service
                        .find_one_by_id(gc_table, Uuid::nil(), Some(&sel), &root_no_hooks())
                        .await?;
                    if found
                        .as_ref()
                        .and_then(|r| r.get("disableUserProjectCreation"))
                        .and_then(Value::as_bool)
                        == Some(true)
                    {
                        return Err(DbError::NotAuthorized(
                            PROJECT_CREATION_RESTRICTED_MESSAGE.to_string(),
                        ));
                    }
                }
            }

            // Copy creator contact fields when not already set on the create payload.
            for (project_col, user_col) in [
                ("createdOwnerName", "name"),
                ("createdOwnerEmail", "email"),
                ("createdOwnerPhone", "companyPhoneNumber"),
                ("createdOwnerCompanyName", "companyName"),
            ] {
                // An address or a number the account got before they were checked is left out,
                // for it would refuse the project.
                let is_storable = |value: &&Value| match (user_col, value.as_str()) {
                    ("email", Some(text)) => email(text).is_ok(),
                    ("companyPhoneNumber", Some(text)) => phone(text).is_ok(),
                    _ => !value.is_null(),
                };
                if data.get(project_col).is_none_or(Value::is_null) {
                    if let Some(val) = user.get(user_col).filter(is_storable) {
                        data.insert(project_col.to_string(), val.clone());
                    }
                }
            }
            for &col in UTM_AND_ATTRIBUTION_COLUMNS {
                if data.get(col).is_none_or(Value::is_null) {
                    if let Some(val) = user.get(col).filter(|v| !v.is_null()) {
                        data.insert(col.to_string(), val.clone());
                    }
                }
            }
        }
    }

    // Check duplicate project name among the creator's projects (case-insensitive trimmed).
    if !props.ignore_hooks {
        let mut candidate_project_ids: HashSet<String> = HashSet::new();
        if let Some(global) = props.user_global_access_permission.as_ref() {
            for pid in &global.project_ids {
                candidate_project_ids.insert(pid.trim().to_ascii_lowercase());
            }
        }
        if let Some(tm_table) = find_table("TeamMember") {
            let mut tmq = Map::new();
            tmq.insert("userId".to_string(), Value::String(creator_id.clone()));
            // A project they are only invited to is not theirs yet.
            tmq.insert("hasAcceptedInvitation".to_string(), Value::Bool(true));
            let tmsel = Map::from_iter([("projectId".to_string(), Value::Bool(true))]);
            let found = service
                .find_by(
                    tm_table,
                    tmq,
                    Some(&tmsel),
                    None,
                    0,
                    LIMIT_MAX,
                    &root_no_hooks(),
                    false,
                )
                .await?;
            for row in found.rows {
                if let Some(pid) = row.get("projectId").and_then(ou_db_pg::relation_id::read) {
                    candidate_project_ids.insert(pid.to_ascii_lowercase());
                }
            }
        }

        if !candidate_project_ids.is_empty() {
            let ids_vec: Vec<Value> = candidate_project_ids
                .into_iter()
                .map(Value::String)
                .collect();
            let mut pq = Map::new();
            pq.insert(
                "_id".to_string(),
                json!({ "_type": "Includes", "value": ids_vec }),
            );
            let psel = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("name".to_string(), Value::Bool(true)),
            ]);
            let existing = service
                .find_by(
                    project_table,
                    pq,
                    Some(&psel),
                    None,
                    0,
                    LIMIT_MAX,
                    &root_no_hooks(),
                    false,
                )
                .await?
                .rows;
            let wanted_lower = project_name.to_ascii_lowercase();
            let duplicate = existing.iter().find(|row| {
                row.get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|n| n.trim().to_ascii_lowercase() == wanted_lower)
            });
            if let Some(duplicate) = duplicate {
                // The project that has the name, where the caller may read it (`NameTakenBy`).
                let holder = duplicate.get("_id").and_then(ou_db_pg::relation_id::read);
                let taken_by = service
                    .taken_by(project_table, holder.as_deref(), false, props)
                    .await;
                return Err(DbError::NameTaken {
                    message: DUPLICATE_PROJECT_NAME_MESSAGE.to_string(),
                    key_columns: vec!["name".to_string()],
                    constraint: None,
                    taken_by: Some(Box::new(taken_by)),
                });
            }
        }
    }

    Ok(())
}

/// Refuses turning on `requireApprovalForIncidentPublicNotes` or
/// `requireApprovalForScheduledMaintenancePublicNotes` when no approval step
/// names at least one approver user or team (`PublicNoteApprovalPolicy.assertCanTurnOn`).
pub async fn assert_public_note_approval_can_turn_on(
    service: &PgService,
    project_table: &'static PgTableDescriptor,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let turning_incident =
        update_by.data.get("requireApprovalForIncidentPublicNotes") == Some(&Value::Bool(true));
    let turning_maintenance = update_by
        .data
        .get("requireApprovalForScheduledMaintenancePublicNotes")
        == Some(&Value::Bool(true));
    if !turning_incident && !turning_maintenance {
        return Ok(());
    }
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let projects = service
        .find_rows_and_hold_update_to_them(project_table, update_by, &select)
        .await?;

    let mut checks: Vec<(&str, &str)> = Vec::new();
    if turning_incident {
        checks.push(("Incident", NO_INCIDENT_PUBLIC_NOTE_APPROVER_MESSAGE));
    }
    if turning_maintenance {
        checks.push((
            "ScheduledMaintenance",
            NO_MAINTENANCE_PUBLIC_NOTE_APPROVER_MESSAGE,
        ));
    }

    for row in &projects {
        let Some(project_id) = row.get("_id").and_then(ou_db_pg::relation_id::read) else {
            continue;
        };
        let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) else {
            continue;
        };
        for &(event_type, message) in &checks {
            let has_approver = if let Some(pool) = service.primary_pool() {
                sqlx::query_scalar::<_, bool>(
                    r#"SELECT EXISTS (
                           SELECT 1 FROM "PublicNoteApprovalStep" s
                           WHERE s."projectId" = $1
                             AND s."eventType" = $2
                             AND s."deletedAt" IS NULL
                             AND (
                               EXISTS (SELECT 1 FROM "PublicNoteApprovalStepUser" u WHERE u."publicNoteApprovalStepId" = s."_id")
                               OR EXISTS (SELECT 1 FROM "PublicNoteApprovalStepTeam" t WHERE t."publicNoteApprovalStepId" = s."_id")
                             )
                       )"#,
                )
                .bind(project_uuid)
                .bind(event_type)
                .fetch_one(pool)
                .await
                .map_err(|err| DbError::Database(err.to_string()))?
            } else if let Some(step_table) = find_table("PublicNoteApprovalStep") {
                let mut sq = Map::new();
                sq.insert("projectId".to_string(), Value::String(project_id.clone()));
                sq.insert(
                    "eventType".to_string(),
                    Value::String(event_type.to_string()),
                );
                let ssel = Map::from_iter([
                    ("_id".to_string(), Value::Bool(true)),
                    ("approverUsers".to_string(), json!({ "_id": true })),
                    ("approverTeams".to_string(), json!({ "_id": true })),
                ]);
                let steps = service
                    .find_by(
                        step_table,
                        sq,
                        Some(&ssel),
                        None,
                        0,
                        LIMIT_MAX,
                        &root_no_hooks(),
                        false,
                    )
                    .await?
                    .rows;
                steps.iter().any(|s| {
                    s.get("approverUsers")
                        .and_then(Value::as_array)
                        .is_some_and(|a| !a.is_empty())
                        || s.get("approverTeams")
                            .and_then(Value::as_array)
                            .is_some_and(|a| !a.is_empty())
                })
            } else {
                false
            };

            if !has_approver {
                return Err(DbError::BadData(message.to_string()));
            }
        }
    }
    Ok(())
}

/// Refuses turning on `requireOnCallPolicyWhenDeclaringIncident` when a project
/// has no active (unarchived) `OnCallDutyPolicy`
/// (`IncidentOnCallPolicyRequirementReader.assertCanTurnOn`).
pub async fn assert_require_on_call_policy_can_turn_on(
    service: &PgService,
    project_table: &'static PgTableDescriptor,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    if update_by
        .data
        .get("requireOnCallPolicyWhenDeclaringIncident")
        != Some(&Value::Bool(true))
    {
        return Ok(());
    }
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let projects = service
        .find_rows_and_hold_update_to_them(project_table, update_by, &select)
        .await?;

    let Some(policy_table) = find_table("OnCallDutyPolicy") else {
        return Ok(());
    };
    for row in &projects {
        let Some(project_id) = row.get("_id").and_then(ou_db_pg::relation_id::read) else {
            continue;
        };
        let active_count = if let Some(pool) = service.primary_pool() {
            if let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) {
                sqlx::query_scalar::<_, i64>(
                    r#"SELECT COUNT(*) FROM "OnCallDutyPolicy"
                       WHERE "projectId" = $1
                         AND "deletedAt" IS NULL
                         AND COALESCE("isArchived", false) = false"#,
                )
                .bind(project_uuid)
                .fetch_one(pool)
                .await
                .map_err(|err| DbError::Database(err.to_string()))?
            } else {
                0
            }
        } else {
            let mut pq = Map::new();
            pq.insert("projectId".to_string(), Value::String(project_id));
            pq.insert("isArchived".to_string(), Value::Bool(false));
            i64::try_from(
                service
                    .count_by(policy_table, pq, None, &root_no_hooks(), false)
                    .await?
                    .count,
            )
            .unwrap_or(i64::MAX)
        };
        if active_count == 0 {
            return Err(DbError::BadData(
                NO_ACTIVE_ON_CALL_POLICY_TO_TURN_ON_MESSAGE.to_string(),
            ));
        }
    }
    Ok(())
}

/// Counts `(total_secrets, covering_secrets)` for `project_id`, excluding any
/// secret IDs in `excluded_ids` (`IncomingRequestSecretService.getCoverageOfProject`).
pub async fn count_incoming_request_secrets(
    service: &PgService,
    project_id: &str,
    excluded_ids: &HashSet<String>,
) -> Result<(usize, usize), DbError> {
    let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) else {
        return Ok((0, 0));
    };
    if let Some(pool) = service.primary_pool() {
        let rows: Vec<(Uuid, Option<String>, bool, bool)> = sqlx::query_as(
            r#"SELECT s."_id",
                      s."monitorAccess",
                      EXISTS (SELECT 1 FROM "IncomingRequestSecretMonitor" m WHERE m."incomingRequestSecretId" = s."_id") AS has_monitors,
                      EXISTS (SELECT 1 FROM "IncomingRequestSecretLabel" l WHERE l."incomingRequestSecretId" = s."_id") AS has_labels
               FROM "IncomingRequestSecret" s
               WHERE s."projectId" = $1 AND s."deletedAt" IS NULL"#,
        )
        .bind(project_uuid)
        .fetch_all(pool)
        .await
        .map_err(|err| DbError::Database(err.to_string()))?;

        let mut total = 0usize;
        let mut covering = 0usize;
        for (sid, access, has_monitors, has_labels) in rows {
            if excluded_ids.contains(&sid.to_string().to_ascii_lowercase()) {
                continue;
            }
            total += 1;
            let mode = access.as_deref().unwrap_or("All Monitors");
            let covers = match mode {
                "All Monitors" => true,
                "Specific Monitors" => has_monitors,
                "Monitors With Labels" => has_labels,
                _ => false,
            };
            if covers {
                covering += 1;
            }
        }
        return Ok((total, covering));
    }

    let Some(secret_table) = find_table("IncomingRequestSecret") else {
        return Ok((0, 0));
    };
    let mut sq = Map::new();
    sq.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    let ssel = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("monitorAccess".to_string(), Value::Bool(true)),
        ("monitors".to_string(), json!({ "_id": true })),
        ("labels".to_string(), json!({ "_id": true })),
    ]);
    let rows = service
        .find_by(
            secret_table,
            sq,
            Some(&ssel),
            None,
            0,
            LIMIT_MAX,
            &root_no_hooks(),
            false,
        )
        .await?
        .rows;

    let mut total = 0usize;
    let mut covering = 0usize;
    for row in rows {
        let Some(sid) = row.get("_id").and_then(ou_db_pg::relation_id::read) else {
            continue;
        };
        if excluded_ids.contains(&sid.to_ascii_lowercase()) {
            continue;
        }
        total += 1;
        let mode = row
            .get("monitorAccess")
            .and_then(Value::as_str)
            .unwrap_or("All Monitors");
        let covers = match mode {
            "All Monitors" => true,
            "Specific Monitors" => row
                .get("monitors")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty()),
            "Monitors With Labels" => row
                .get("labels")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty()),
            _ => false,
        };
        if covers {
            covering += 1;
        }
    }
    Ok((total, covering))
}

/// Refuses turning on `requireIncomingRequestSecret` when a project has no
/// secret or no secret covering at least one monitor
/// (`ProjectService.assertIncomingRequestSecretCanTurnOn`).
pub async fn assert_incoming_request_secret_can_turn_on(
    service: &PgService,
    project_table: &'static PgTableDescriptor,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    if update_by.data.get("requireIncomingRequestSecret") != Some(&Value::Bool(true)) {
        return Ok(());
    }
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let projects = service
        .find_rows_and_hold_update_to_them(project_table, update_by, &select)
        .await?;
    let empty = HashSet::new();
    for row in &projects {
        let Some(project_id) = row.get("_id").and_then(ou_db_pg::relation_id::read) else {
            continue;
        };
        let (total, covering) =
            count_incoming_request_secrets(service, &project_id, &empty).await?;
        if total < 1 {
            return Err(DbError::BadData(
                NO_INCOMING_REQUEST_SECRET_TO_REQUIRE_MESSAGE.to_string(),
            ));
        }
        if covering < 1 {
            return Err(DbError::BadData(
                NO_COVERING_INCOMING_REQUEST_SECRET_MESSAGE.to_string(),
            ));
        }
    }
    Ok(())
}

/// Verifies every ID in `keepIncidentsInPostmortemStatusIds` belongs to the
/// project being updated (`ProjectService.assertKeptPostmortemStatusesAreTheProjects`).
pub async fn assert_kept_postmortem_statuses_are_the_projects(
    service: &PgService,
    project_table: &'static PgTableDescriptor,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let chosen = ChosenIds {
        column: "keepIncidentsInPostmortemStatusIds",
        tables: &["IncidentPostmortemStatus"],
        refusal: KEPT_POSTMORTEM_STATUS_NOT_THE_PROJECTS_MESSAGE,
    };
    chosen
        .assert_are_the_projects(service, project_table, update_by)
        .await
}

/// Verifies every id in `onCallLimitExemptSeverityIds` is an incident severity or an alert
/// severity of the project being updated.
pub async fn assert_severities_let_through_are_the_projects(
    service: &PgService,
    project_table: &'static PgTableDescriptor,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let chosen = ChosenIds {
        column: "onCallLimitExemptSeverityIds",
        tables: &["IncidentSeverity", "AlertSeverity"],
        refusal: SEVERITY_LET_THROUGH_NOT_THE_PROJECTS_MESSAGE,
    };
    chosen
        .assert_are_the_projects(service, project_table, update_by)
        .await
}

/// A setting of a project that names records of its own by their ids.
struct ChosenIds {
    column: &'static str,
    /// Where these records are.
    tables: &'static [&'static str],
    /// What refuses one that is not the project's.
    refusal: &'static str,
}

impl ChosenIds {
    async fn assert_are_the_projects(
        &self,
        service: &PgService,
        project_table: &'static PgTableDescriptor,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let ids: Vec<Value> = update_by
            .data
            .get(self.column)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|id| Value::String(id.trim().to_ascii_lowercase()))
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        let projects = service
            .find_rows_and_hold_update_to_them(project_table, update_by, &select)
            .await?;
        for row in &projects {
            let Some(project_id) = row.get("_id").and_then(ou_db_pg::relation_id::read) else {
                continue;
            };
            let query = Map::from_iter([
                ("projectId".to_string(), Value::String(project_id)),
                (
                    "_id".to_string(),
                    json!({ "_type": "Includes", "value": ids }),
                ),
            ]);
            let mut found = 0;
            for table in self.tables.iter().filter_map(|table| find_table(table)) {
                found += service
                    .count_by(table, query.clone(), None, &root_no_hooks(), false)
                    .await?
                    .count;
            }
            if found as usize != ids.len() {
                return Err(DbError::BadData(self.refusal.to_string()));
            }
        }
        Ok(())
    }
}

/// Holds each share of a signal that the update sets to what the server's admin gives the project
/// (`ProjectService.assertProjectSignalSharesWithinProject`).
pub async fn assert_signal_shares_are_within_the_project(
    service: &PgService,
    project_table: &'static PgTableDescriptor,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let sets_a_share = TELEMETRY_BUDGET_PROJECT_SHARE_COLUMNS
        .iter()
        .any(|column| update_by.data.get(*column).is_some_and(Value::is_number));
    let Some(pool) = service.primary_pool().filter(|_| sets_a_share) else {
        return Ok(());
    };
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let projects = service
        .find_rows_and_hold_update_to_them(project_table, update_by, &select)
        .await?;
    for project in &projects {
        if let Some(id) = project.get("_id").and_then(ou_db_pg::relation_id::read) {
            refuse_shares_above_project(pool, &id, &update_by.data).await?;
        }
    }
    Ok(())
}

/// Verifies any changed `*NumbersStartAt` is strictly above the project's
/// current counter (`ProjectService.checkNumbersStartAboveHighest`).
pub async fn check_numbers_start_above_highest(
    service: &PgService,
    project_table: &'static PgTableDescriptor,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let changing: Vec<(&str, &str, &str, &str)> = NUMBERED_RECORD_KINDS
        .iter()
        .copied()
        .filter(|&(_, starts_at, _, _)| update_by.data.get(starts_at).is_some_and(|v| !v.is_null()))
        .collect();
    if changing.is_empty() {
        return Ok(());
    }

    let mut select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    for &(counter_col, starts_at_col, _, _) in &changing {
        select.insert(counter_col.to_string(), Value::Bool(true));
        select.insert(starts_at_col.to_string(), Value::Bool(true));
    }
    let projects = service
        .find_rows_and_hold_update_to_them(project_table, update_by, &select)
        .await?;

    for row in &projects {
        for &(counter_col, starts_at_col, title, record_name) in &changing {
            let Some(new_start) = update_by.data.get(starts_at_col).and_then(coerce_i64) else {
                continue;
            };
            let existing_start = row.get(starts_at_col).and_then(coerce_i64);
            if existing_start == Some(new_start) {
                continue;
            }
            let highest = row.get(counter_col).and_then(coerce_i64).unwrap_or(0);
            if new_start <= highest {
                return Err(DbError::BadData(format!(
                    "{title} must be higher than {highest}, the highest {record_name} number used so far. A number is never used twice."
                )));
            }
        }
    }
    Ok(())
}

/// Verifies `securityCaseAiHoldBelowPriorityId` references a live, unarchived
/// `SecurityCasePriority` of the project (`ProjectService.checkSecurityCaseAiHoldPriority`).
pub async fn check_security_case_ai_hold_priority(
    service: &PgService,
    project_table: &'static PgTableDescriptor,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let Some(picked_val) = update_by
        .data
        .get("securityCaseAiHoldBelowPriorityId")
        .filter(|v| !v.is_null())
        .cloned()
    else {
        return Ok(());
    };
    let Some(picked_id) = ou_db_pg::relation_id::read(&picked_val)
        .and_then(|s| Uuid::parse_str(s.trim()).ok().map(|u| u.to_string()))
    else {
        return Err(DbError::BadData(
            "Pick one of this project's case priorities for OneUptime AI to respond first below."
                .to_string(),
        ));
    };
    let Some(priority_table) = find_table("SecurityCasePriority") else {
        return Ok(());
    };
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let projects = service
        .find_rows_and_hold_update_to_them(project_table, update_by, &select)
        .await?;

    for row in &projects {
        let Some(project_id) = row.get("_id").and_then(ou_db_pg::relation_id::read) else {
            continue;
        };
        let mut pq = Map::new();
        pq.insert("projectId".to_string(), Value::String(project_id));
        pq.insert("_id".to_string(), Value::String(picked_id.clone()));
        let psel = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("name".to_string(), Value::Bool(true)),
            ("isArchived".to_string(), Value::Bool(true)),
        ]);
        let found = service
            .find_by(
                priority_table,
                pq,
                Some(&psel),
                None,
                0,
                1,
                &root_no_hooks(),
                false,
            )
            .await?;
        let Some(priority) = found.rows.first() else {
            return Err(DbError::BadData(
                "Pick one of this project's case priorities for OneUptime AI to respond first below.".to_string(),
            ));
        };
        if priority.get("isArchived") == Some(&Value::Bool(true)) {
            let name = priority
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("This priority");
            return Err(DbError::BadData(format!(
                "{name} is archived. Pick a priority your cases still use for OneUptime AI to respond first below."
            )));
        }
    }
    Ok(())
}

/// The column of the most days telemetry may be kept, of the server and of a project.
const MOST_TELEMETRY_DAYS: &str = "maxTelemetryRetentionInDays";

/// The most days telemetry may be kept as the row says that `which` finds: the server's own
/// (`GlobalConfig`), or a project's (`Project`).
///
/// # Errors
///
/// When it cannot be read: a number of days that nothing was compared with may not be saved.
pub async fn most_telemetry_days(
    service: &PgService,
    table: &str,
    which: PgRow,
) -> Result<Option<i64>, DbError> {
    let Some(table) = find_table(table) else {
        return Ok(None);
    };
    let select = Map::from_iter([(MOST_TELEMETRY_DAYS.to_string(), Value::Bool(true))]);
    let props = root_no_hooks();
    let found = service
        .find_by(table, which, Some(&select), None, 0, 1, &props, false)
        .await?;
    let days = found
        .rows
        .first()
        .and_then(|row| row.get(MOST_TELEMETRY_DAYS));
    Ok(days.and_then(coerce_i64))
}

/// Refuses days in `patch` that are longer than the project may keep its telemetry: its default
/// and those of each type of telemetry, held to the project's own maximum or else to the
/// server's (`assertProjectTelemetryRetentionWithinLimit`). The server's own writes are not held
/// to it.
pub async fn assert_project_telemetry_retention_within_limit(
    service: &PgService,
    project_table: &'static PgTableDescriptor,
    patch: &PgRow,
    update_by: Option<&mut UpdateBy>,
    is_root: bool,
) -> Result<(), DbError> {
    let default = patch
        .get("defaultTelemetryRetentionInDays")
        .and_then(coerce_i64);
    let config = patch
        .get("telemetryRetentionConfig")
        .filter(|config| config.is_object());
    if is_root || (default.is_none() && config.is_none()) {
        return Ok(());
    }

    let server_max = most_telemetry_days(service, "GlobalConfig", Map::new()).await?;
    let check_against = |own_max: Option<&Value>| -> Result<(), DbError> {
        let Some(max) = RetentionMaximum::of(own_max.and_then(coerce_i64), server_max) else {
            return Ok(());
        };
        let refused = |why: TelemetryValidationError| DbError::BadData(why.to_string());
        if let Some(days) = default {
            max.check(days as f64, DEFAULT_TELEMETRY_RETENTION_TITLE)
                .map_err(refused)?;
        }
        config.map_or(Ok(()), |config| max.check_config(config).map_err(refused))
    };

    // A maximum that the same save sets or clears holds already.
    let set_with_it = patch.get(MOST_TELEMETRY_DAYS);
    let (Some(update_by), None) = (update_by, set_with_it) else {
        return check_against(set_with_it);
    };
    let columns = ["_id", MOST_TELEMETRY_DAYS].map(|name| (name.to_string(), Value::Bool(true)));
    let select = Map::from_iter(columns);
    let projects = service
        .find_rows_and_hold_update_to_them(project_table, update_by, &select)
        .await?;
    for project in &projects {
        check_against(project.get(MOST_TELEMETRY_DAYS))?;
    }
    Ok(())
}
