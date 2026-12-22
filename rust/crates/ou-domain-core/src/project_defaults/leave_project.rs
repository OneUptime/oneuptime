//! Leave-project cleanup and on-call time log termination.

use super::*;

// ============================================================================
// Leave-project cleanup (`#14486` Finding 5, Node `TeamMemberService` +
// `ProjectLeaveAccessCleanup` + `ProjectLeaveResourceCleanup` +
// `ProjectLeaveNotificationCleanup`)
// ============================================================================

/// Non-lifecycle `<Resource>OwnerUser` tables whose rows for a departed user
/// are deleted unconditionally (`ProjectLeaveResourceCleanup.getOwnerUserTables`).
pub(super) const UNCONDITIONAL_OWNER_USER_TABLES: &[&str] = &[
    "AIAgentOwnerUser",
    "CephClusterOwnerUser",
    "CloudResourceOwnerUser",
    "DashboardOwnerUser",
    "DataAssetOwnerUser",
    "DataPipelineOwnerUser",
    "DataStoreOwnerUser",
    "DatabaseServerOwnerUser",
    "DockerHostOwnerUser",
    "DockerSwarmClusterOwnerUser",
    "HostOwnerUser",
    "IncidentTemplateOwnerUser",
    "IncomingCallPolicyOwnerUser",
    "IoTFleetOwnerUser",
    "KubernetesClusterOwnerUser",
    "MessageQueueOwnerUser",
    "MonitorGroupOwnerUser",
    "MonitorOwnerUser",
    "NetworkDeviceOwnerUser",
    "NetworkSiteOwnerUser",
    "OnCallDutyPolicyOwnerUser",
    "OnCallDutyPolicyScheduleOwnerUser",
    "OpenStackCloudOwnerUser",
    "PodmanHostOwnerUser",
    "ProbeOwnerUser",
    "ProxmoxClusterOwnerUser",
    "RumApplicationOwnerUser",
    "RunbookOwnerUser",
    "RunnerOwnerUser",
    "ScheduledMaintenanceTemplateOwnerUser",
    "ServerlessFunctionOwnerUser",
    "ServiceLevelObjectiveOwnerUser",
    "ServiceOwnerUser",
    "StatusPageOwnerUser",
    "StorageArrayOwnerUser",
    "TeamOwnerUser",
    "VMwareVCenterOwnerUser",
    "WorkflowOwnerUser",
    "XcpNgPoolOwnerUser",
];

/// Personal per-project access tables deleted first when a user leaves a
/// project (`ProjectLeaveAccessCleanup.getPersonalAccessTables`).
pub(super) const PERSONAL_ACCESS_TABLES: &[&str] = &[
    "McpOAuthGrant",
    "UserProjectSsoConsent",
    "UserProjectSsoIdentity",
];

/// Personal per-project notification tables deleted in order when a user leaves
/// a project (`ProjectLeaveNotificationCleanup.getPersonalNotificationTables`).
/// `UserNotificationEmailRollupItem` is handled separately with `"sentAt" IS NULL`.
pub(super) const PERSONAL_NOTIFICATION_TABLES: &[&str] = &[
    "UserNotificationRule",
    "UserEmail",
    "UserSMS",
    "UserCall",
    "UserWhatsApp",
    "UserTelegram",
    "UserPush",
    "UserWebhook",
    "UserSlack",
    "UserMicrosoftTeams",
    "UserMattermost",
    "UserNotificationSetting",
    "UserNotificationEmailRollupSetting",
    "UserIncomingCallNumber",
    "UserOnCallShiftReminder",
];

/// Summary of rows cleaned up by [`leave_project`], returned for logging and
/// integration tests.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LeaveProjectReport {
    /// Whether the user had no remaining accepted memberships in the project
    /// and leave-project cleanup ran.
    pub ran: bool,
    pub ended_time_logs: u64,
    pub removed_access_rows: u64,
    pub removed_layer_users: u64,
    pub removed_escalation_rule_users: u64,
    pub removed_user_overrides: u64,
    pub personal_feed_disabled: bool,
    pub rotated_shared_feeds: u64,
    pub removed_open_incident_episode_roles: u64,
    pub removed_open_incident_roles: u64,
    pub removed_owner_user_rows: u64,
    pub removed_workspace_tokens: u64,
    pub removed_notification_rows: u64,
}

/// Ends open on-call time logs for `(project_id, user_id, team_id)` when a
/// member leaves a team (`TeamMemberService.endOnCallTimeLogsOfRemovedMembers`).
pub async fn end_on_call_time_logs_for_team(
    pool: &PgPool,
    project_id: &str,
    user_id: &str,
    team_id: &str,
) -> u64 {
    let (Ok(pid), Ok(uid), Ok(tid)) = (
        Uuid::parse_str(project_id.trim()),
        Uuid::parse_str(user_id.trim()),
        Uuid::parse_str(team_id.trim()),
    ) else {
        return 0;
    };
    match sqlx::query(
        r#"UPDATE "OnCallDutyPolicyTimeLog"
           SET "endsAt" = now(), "updatedAt" = now(), "version" = "version" + 1
           WHERE "projectId" = $1 AND "userId" = $2 AND "teamId" = $3
             AND "endsAt" IS NULL AND "deletedAt" IS NULL"#,
    )
    .bind(pid)
    .bind(uid)
    .bind(tid)
    .execute(pool)
    .await
    {
        Ok(res) => res.rows_affected(),
        Err(err) => {
            warn!(
                project_id = %project_id,
                user_id = %user_id,
                team_id = %team_id,
                error = %err,
                "failed to end on-call time logs for removed team member (best-effort)"
            );
            0
        }
    }
}

pub(super) fn mint_calendar_feed_token() -> (String, String, String) {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let token = URL_SAFE_NO_PAD.encode(bytes);
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    let token_hash = hex::encode(hasher.finalize());
    let token_hint: String = token
        .chars()
        .rev()
        .take(4)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    (token, token_hash, token_hint)
}

pub(super) async fn open_incident_state_ids(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "order"::int4 AS "order", "isResolvedState" FROM "IncidentState"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let resolved_order: Option<i32> = rows
        .iter()
        .filter(|r| {
            r.try_get::<Option<bool>, _>("isResolvedState")
                .ok()
                .flatten()
                == Some(true)
        })
        .filter_map(|r| r.try_get::<Option<i32>, _>("order").ok().flatten())
        .min();
    Ok(rows
        .iter()
        .filter_map(|r| {
            let id: Uuid = r.try_get("_id").ok()?;
            let is_resolved = r
                .try_get::<Option<bool>, _>("isResolvedState")
                .ok()
                .flatten()
                .unwrap_or(false);
            if is_resolved {
                return None;
            }
            if let Some(res_ord) = resolved_order {
                let ord = r
                    .try_get::<Option<i32>, _>("order")
                    .ok()
                    .flatten()
                    .unwrap_or(0);
                if ord >= res_ord {
                    return None;
                }
            }
            Some(id)
        })
        .collect())
}

pub(super) async fn open_alert_state_ids(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "order"::int4 AS "order", "isResolvedState" FROM "AlertState"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let resolved_order: Option<i32> = rows
        .iter()
        .filter(|r| {
            r.try_get::<Option<bool>, _>("isResolvedState")
                .ok()
                .flatten()
                == Some(true)
        })
        .filter_map(|r| r.try_get::<Option<i32>, _>("order").ok().flatten())
        .min();
    Ok(rows
        .iter()
        .filter_map(|r| {
            let id: Uuid = r.try_get("_id").ok()?;
            let is_resolved = r
                .try_get::<Option<bool>, _>("isResolvedState")
                .ok()
                .flatten()
                .unwrap_or(false);
            if is_resolved {
                return None;
            }
            if let Some(res_ord) = resolved_order {
                let ord = r
                    .try_get::<Option<i32>, _>("order")
                    .ok()
                    .flatten()
                    .unwrap_or(0);
                if ord >= res_ord {
                    return None;
                }
            }
            Some(id)
        })
        .collect())
}

pub(super) async fn open_scheduled_maintenance_state_ids(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "order"::int4 AS "order", "isEndedState", "isResolvedState" FROM "ScheduledMaintenanceState"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let ended_order: Option<i32> = rows
        .iter()
        .filter(|r| {
            r.try_get::<Option<bool>, _>("isEndedState").ok().flatten() == Some(true)
                || r.try_get::<Option<bool>, _>("isResolvedState")
                    .ok()
                    .flatten()
                    == Some(true)
        })
        .filter_map(|r| r.try_get::<Option<i32>, _>("order").ok().flatten())
        .min();
    Ok(rows
        .iter()
        .filter_map(|r| {
            let id: Uuid = r.try_get("_id").ok()?;
            let is_over = r
                .try_get::<Option<bool>, _>("isEndedState")
                .ok()
                .flatten()
                .unwrap_or(false)
                || r.try_get::<Option<bool>, _>("isResolvedState")
                    .ok()
                    .flatten()
                    .unwrap_or(false);
            if is_over {
                return None;
            }
            if let Some(end_ord) = ended_order {
                let ord = r
                    .try_get::<Option<i32>, _>("order")
                    .ok()
                    .flatten()
                    .unwrap_or(0);
                if ord >= end_ord {
                    return None;
                }
            }
            Some(id)
        })
        .collect())
}

/// Cleans up everything attached to `(user_id, project_id)` once the user no
/// longer holds ANY accepted membership in `project_id` (`#14486` Finding 5,
/// matching Node's `TeamMemberService.onDeleteSuccess` leave cleanups).
///
/// Each step is isolated and best-effort so a single table error never leaves
/// standing access or notification channels behind.
pub async fn leave_project(
    pool: &PgPool,
    user_id: &str,
    project_id: &str,
    had_accepted_membership: bool,
) -> LeaveProjectReport {
    let mut report = LeaveProjectReport::default();
    let (Ok(uid), Ok(pid)) = (
        Uuid::parse_str(user_id.trim()),
        Uuid::parse_str(project_id.trim()),
    ) else {
        return report;
    };

    // Only run once the user holds zero accepted memberships in the project.
    let remaining: i64 = match sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "TeamMember"
           WHERE "projectId" = $1 AND "userId" = $2
             AND "hasAcceptedInvitation" = true AND "deletedAt" IS NULL"#,
    )
    .bind(pid)
    .bind(uid)
    .fetch_one(pool)
    .await
    {
        Ok(n) => n,
        Err(err) => {
            warn!(
                project_id = %project_id,
                user_id = %user_id,
                error = %err,
                "failed to check remaining memberships in leave_project"
            );
            return report;
        }
    };
    if remaining > 0 {
        return report;
    }
    report.ran = true;

    cleanup_on_call_access_and_calendars(
        pool,
        pid,
        uid,
        project_id,
        user_id,
        had_accepted_membership,
        &mut report,
    )
    .await;
    cleanup_open_resource_roles_and_owners(pool, pid, uid, project_id, user_id, &mut report).await;
    cleanup_workspace_and_notifications(pool, pid, uid, project_id, user_id, &mut report).await;

    report
}

async fn cleanup_on_call_access_and_calendars(
    pool: &PgPool,
    pid: Uuid,
    uid: Uuid,
    project_id: &str,
    user_id: &str,
    had_accepted_membership: bool,
    report: &mut LeaveProjectReport,
) {
    // 0. End any open on-call time logs for this user in the project.
    if let Ok(res) = sqlx::query(
        r#"UPDATE "OnCallDutyPolicyTimeLog"
           SET "endsAt" = now(), "updatedAt" = now(), "version" = "version" + 1
           WHERE "projectId" = $1 AND "userId" = $2
             AND "endsAt" IS NULL AND "deletedAt" IS NULL"#,
    )
    .bind(pid)
    .bind(uid)
    .execute(pool)
    .await
    {
        report.ended_time_logs = res.rows_affected();
    }

    // 1. Personal project access (MCP grants, SSO consent, SSO identity).
    for table in PERSONAL_ACCESS_TABLES {
        let sql = format!(
            r#"DELETE FROM "{table}" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#
        );
        match sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(pid)
            .bind(uid)
            .execute(pool)
            .await
        {
            Ok(res) => report.removed_access_rows += res.rows_affected(),
            Err(err) => warn!(
                table = %table,
                project_id = %project_id,
                user_id = %user_id,
                error = %err,
                "leave_project: failed to remove personal access rows (best-effort)"
            ),
        }
    }

    // 2. On-call schedule layers, resequence layer order, clear schedule roster pointer.
    if let Ok(layer_rows) = sqlx::query(
        r#"SELECT DISTINCT "onCallDutyPolicyScheduleId", "onCallDutyPolicyScheduleLayerId"
           FROM "OnCallDutyPolicyScheduleLayerUser"
           WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(pid)
    .bind(uid)
    .fetch_all(pool)
    .await
    {
        let layer_ids: Vec<Uuid> = layer_rows
            .iter()
            .filter_map(|r| {
                r.try_get::<Option<Uuid>, _>("onCallDutyPolicyScheduleLayerId")
                    .ok()
                    .flatten()
            })
            .collect();
        if let Ok(res) = sqlx::query(
            r#"DELETE FROM "OnCallDutyPolicyScheduleLayerUser"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(uid)
        .execute(pool)
        .await
        {
            report.removed_layer_users = res.rows_affected();
        }
        for layer_id in layer_ids {
            let _ = sqlx::query(
                r#"WITH ranked AS (
                     SELECT "_id", ROW_NUMBER() OVER (ORDER BY "order" ASC NULLS LAST, "createdAt" ASC, "_id" ASC) AS rn
                     FROM "OnCallDutyPolicyScheduleLayerUser"
                     WHERE "onCallDutyPolicyScheduleLayerId" = $1 AND "deletedAt" IS NULL
                   )
                   UPDATE "OnCallDutyPolicyScheduleLayerUser" AS t
                   SET "order" = ranked.rn::int, "updatedAt" = now()
                   FROM ranked
                   WHERE t."_id" = ranked."_id" AND t."order" IS DISTINCT FROM ranked.rn::int"#,
            )
            .bind(layer_id)
            .execute(pool)
            .await;
        }
        let _ = sqlx::query(
            r#"UPDATE "OnCallDutyPolicySchedule"
               SET "currentUserIdOnRoster" = CASE WHEN "currentUserIdOnRoster" = $2 THEN NULL ELSE "currentUserIdOnRoster" END,
                   "nextUserIdOnRoster" = CASE WHEN "nextUserIdOnRoster" = $2 THEN NULL ELSE "nextUserIdOnRoster" END,
                   "updatedAt" = now()
               WHERE "projectId" = $1
                 AND ("currentUserIdOnRoster" = $2 OR "nextUserIdOnRoster" = $2)
                 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(uid)
        .execute(pool)
        .await;
    }

    // 3. On-call escalation-rule user rows.
    if let Ok(res) = sqlx::query(
        r#"DELETE FROM "OnCallDutyPolicyEscalationRuleUser"
           WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(pid)
    .bind(uid)
    .execute(pool)
    .await
    {
        report.removed_escalation_rule_users = res.rows_affected();
    }

    // 4. Non-ended on-call user overrides naming the user on either side.
    if let Ok(res) = sqlx::query(
        r#"DELETE FROM "OnCallDutyPolicyUserOverride"
           WHERE "projectId" = $1
             AND ("overrideUserId" = $2 OR "routeAlertsToUserId" = $2)
             AND "endsAt" > now()
             AND "deletedAt" IS NULL"#,
    )
    .bind(pid)
    .bind(uid)
    .execute(pool)
    .await
    {
        report.removed_user_overrides = res.rows_affected();
    }

    // 5. Personal calendar feed: disable (do not delete).
    if let Ok(res) = sqlx::query(
        r#"UPDATE "UserOnCallCalendarFeed"
           SET "isEnabled" = false, "updatedAt" = now(), "version" = "version" + 1
           WHERE "projectId" = $1 AND "userId" = $2
             AND "isEnabled" = true AND "deletedAt" IS NULL"#,
    )
    .bind(pid)
    .bind(uid)
    .execute(pool)
    .await
    {
        report.personal_feed_disabled = res.rows_affected() > 0;
    }

    // 6. Rotate opted-in shared calendar feeds when an accepted membership ended.
    if had_accepted_membership {
        for feed_table in [
            "OnCallDutyPolicyScheduleCalendarFeed",
            "ProjectOnCallCalendarFeed",
        ] {
            let select_sql = format!(
                r#"SELECT "_id" FROM "{feed_table}"
                   WHERE "projectId" = $1 AND "isEnabled" = true
                     AND "rotateWhenMemberLeaves" = true AND "deletedAt" IS NULL"#
            );
            if let Ok(feed_ids) = sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(select_sql))
                .bind(pid)
                .fetch_all(pool)
                .await
            {
                for feed_id in feed_ids {
                    let (token, token_hash, token_hint) = mint_calendar_feed_token();
                    let update_sql = format!(
                        r#"UPDATE "{feed_table}"
                           SET "previousTokenHash" = "tokenHash",
                               "previousTokenExpiresAt" = CASE WHEN "tokenHash" IS NOT NULL THEN now() + interval '30 days' ELSE NULL END,
                               "token" = $2,
                               "tokenHash" = $3,
                               "tokenHint" = $4,
                               "rotatedAt" = now(),
                               "updatedAt" = now(),
                               "version" = "version" + 1
                           WHERE "_id" = $1 AND "deletedAt" IS NULL"#
                    );
                    if let Ok(res) = sqlx::query(sqlx::AssertSqlSafe(update_sql))
                        .bind(feed_id)
                        .bind(token)
                        .bind(token_hash)
                        .bind(token_hint)
                        .execute(pool)
                        .await
                    {
                        report.rotated_shared_feeds += res.rows_affected();
                    }
                }
            }
        }
    }
}

async fn cleanup_open_resource_roles_and_owners(
    pool: &PgPool,
    pid: Uuid,
    uid: Uuid,
    project_id: &str,
    user_id: &str,
    report: &mut LeaveProjectReport,
) {
    // 7. Resource assignments: open incident episode roles, open incident roles,
    //    open lifecycle owner rows, and all non-lifecycle owner rows.
    let open_inc_states = match open_incident_state_ids(pool, pid).await {
        Ok(ids) => ids,
        Err(err) => {
            warn!(
                project_id = %project_id,
                user_id = %user_id,
                error = %err,
                "leave_project: failed to query open IncidentState rows; skipping open incident role/owner cleanup"
            );
            Vec::new()
        }
    };
    if !open_inc_states.is_empty() {
        if let Ok(res) = sqlx::query(
            r#"DELETE FROM "IncidentEpisodeRoleMember" m
               USING "IncidentEpisode" ep
               WHERE m."incidentEpisodeId" = ep."_id"
                 AND m."projectId" = $1 AND m."userId" = $2
                 AND ep."projectId" = $1
                 AND ep."currentIncidentStateId" = ANY($3::uuid[])
                 AND m."deletedAt" IS NULL AND ep."deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(uid)
        .bind(&open_inc_states)
        .execute(pool)
        .await
        {
            report.removed_open_incident_episode_roles = res.rows_affected();
        }

        if let Ok(res) = sqlx::query(
            r#"DELETE FROM "IncidentMember" m
               USING "Incident" inc
               WHERE m."incidentId" = inc."_id"
                 AND m."projectId" = $1 AND m."userId" = $2
                 AND inc."projectId" = $1
                 AND inc."currentIncidentStateId" = ANY($3::uuid[])
                 AND m."deletedAt" IS NULL AND inc."deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(uid)
        .bind(&open_inc_states)
        .execute(pool)
        .await
        {
            report.removed_open_incident_roles = res.rows_affected();
        }

        for (owner_table, fk_col, parent_table) in [
            ("IncidentOwnerUser", "incidentId", "Incident"),
            (
                "IncidentEpisodeOwnerUser",
                "incidentEpisodeId",
                "IncidentEpisode",
            ),
        ] {
            let sql = format!(
                r#"DELETE FROM "{owner_table}" o
                   USING "{parent_table}" p
                   WHERE o."{fk_col}" = p."_id"
                     AND o."projectId" = $1 AND o."userId" = $2
                     AND p."projectId" = $1
                     AND p."currentIncidentStateId" = ANY($3::uuid[])
                     AND o."deletedAt" IS NULL AND p."deletedAt" IS NULL"#
            );
            if let Ok(res) = sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(pid)
                .bind(uid)
                .bind(&open_inc_states)
                .execute(pool)
                .await
            {
                report.removed_owner_user_rows += res.rows_affected();
            }
        }
    }

    let open_alert_states = match open_alert_state_ids(pool, pid).await {
        Ok(ids) => ids,
        Err(err) => {
            warn!(
                project_id = %project_id,
                user_id = %user_id,
                error = %err,
                "leave_project: failed to query open AlertState rows; skipping open alert owner cleanup"
            );
            Vec::new()
        }
    };
    if !open_alert_states.is_empty() {
        for (owner_table, fk_col, parent_table) in [
            ("AlertOwnerUser", "alertId", "Alert"),
            ("AlertEpisodeOwnerUser", "alertEpisodeId", "AlertEpisode"),
        ] {
            let sql = format!(
                r#"DELETE FROM "{owner_table}" o
                   USING "{parent_table}" p
                   WHERE o."{fk_col}" = p."_id"
                     AND o."projectId" = $1 AND o."userId" = $2
                     AND p."projectId" = $1
                     AND p."currentAlertStateId" = ANY($3::uuid[])
                     AND o."deletedAt" IS NULL AND p."deletedAt" IS NULL"#
            );
            if let Ok(res) = sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(pid)
                .bind(uid)
                .bind(&open_alert_states)
                .execute(pool)
                .await
            {
                report.removed_owner_user_rows += res.rows_affected();
            }
        }
    }

    let open_sm_states = match open_scheduled_maintenance_state_ids(pool, pid).await {
        Ok(ids) => ids,
        Err(err) => {
            warn!(
                project_id = %project_id,
                user_id = %user_id,
                error = %err,
                "leave_project: failed to query open ScheduledMaintenanceState rows; skipping open maintenance owner cleanup"
            );
            Vec::new()
        }
    };
    if !open_sm_states.is_empty() {
        if let Ok(res) = sqlx::query(
            r#"DELETE FROM "ScheduledMaintenanceOwnerUser" o
               USING "ScheduledMaintenance" p
               WHERE o."scheduledMaintenanceId" = p."_id"
                 AND o."projectId" = $1 AND o."userId" = $2
                 AND p."projectId" = $1
                 AND p."currentScheduledMaintenanceStateId" = ANY($3::uuid[])
                 AND o."deletedAt" IS NULL AND p."deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(uid)
        .bind(&open_sm_states)
        .execute(pool)
        .await
        {
            report.removed_owner_user_rows += res.rows_affected();
        }
    }

    for owner_table in UNCONDITIONAL_OWNER_USER_TABLES {
        let sql = format!(
            r#"DELETE FROM "{owner_table}" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#
        );
        match sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(pid)
            .bind(uid)
            .execute(pool)
            .await
        {
            Ok(res) => report.removed_owner_user_rows += res.rows_affected(),
            Err(err) => warn!(
                table = %owner_table,
                project_id = %project_id,
                user_id = %user_id,
                error = %err,
                "leave_project: failed to remove owner rows (best-effort)"
            ),
        }
    }
}

async fn cleanup_workspace_and_notifications(
    pool: &PgPool,
    pid: Uuid,
    uid: Uuid,
    project_id: &str,
    user_id: &str,
    report: &mut LeaveProjectReport,
) {
    // 8. Workspace account links (Slack / Microsoft Teams).
    if let Ok(res) = sqlx::query(
        r#"DELETE FROM "WorkspaceUserAuthToken"
           WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(pid)
    .bind(uid)
    .execute(pool)
    .await
    {
        report.removed_workspace_tokens = res.rows_affected();
    }

    // 9. Personal notification rules, methods, settings, rollups, shift reminders.
    for table in PERSONAL_NOTIFICATION_TABLES {
        let sql = format!(
            r#"DELETE FROM "{table}" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#
        );
        match sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(pid)
            .bind(uid)
            .execute(pool)
            .await
        {
            Ok(res) => report.removed_notification_rows += res.rows_affected(),
            Err(err) => warn!(
                table = %table,
                project_id = %project_id,
                user_id = %user_id,
                error = %err,
                "leave_project: failed to remove personal notification rows (best-effort)"
            ),
        }
    }
    if let Ok(res) = sqlx::query(
        r#"DELETE FROM "UserNotificationEmailRollupItem"
           WHERE "projectId" = $1 AND "userId" = $2
             AND "sentAt" IS NULL AND "deletedAt" IS NULL"#,
    )
    .bind(pid)
    .bind(uid)
    .execute(pool)
    .await
    {
        report.removed_notification_rows += res.rows_affected();
    }
}
