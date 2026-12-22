//! Shared project-leave clean-up when a user no longer holds any accepted membership
//! in a project (`#14489` Finding 2, `TeamMemberService.ts:3502-4150`).
//!
//! Called from Enterprise SCIM deprovisioning (`ou-ee::pg_scim`) and ready to be called
//! from `TeamMemberHooks::on_delete_success` in `ou-domain-core`.

use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

/// Per-project personal access tables removed when a user leaves a project
/// (`ProjectLeaveAccessCleanup.ts`).
const PERSONAL_ACCESS_TABLES: &[&str] = &[
    "McpOAuthGrant",
    "UserProjectSsoConsent",
    "UserProjectSsoIdentity",
];

/// Per-project resource owner and role tables removed when a user leaves a project
/// (`ProjectLeaveResourceCleanup.ts`).
const RESOURCE_ASSIGNMENT_TABLES: &[&str] = &[
    "IncidentMember",
    "IncidentEpisodeRoleMember",
    "AIAgentOwnerUser",
    "AlertEpisodeOwnerUser",
    "AlertOwnerUser",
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
    "IncidentEpisodeOwnerUser",
    "IncidentOwnerUser",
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
    "ScheduledMaintenanceOwnerUser",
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

/// Per-project personal notification methods, rules, settings, rollup preferences,
/// and shift reminders removed when a user leaves a project
/// (`ProjectLeaveNotificationCleanup.ts`).
const PERSONAL_NOTIFICATION_TABLES: &[&str] = &[
    "UserCall",
    "UserEmail",
    "UserIncomingCallNumber",
    "UserMattermost",
    "UserMicrosoftTeams",
    "UserNotificationEmailRollupItem",
    "UserNotificationEmailRollupSetting",
    "UserNotificationRule",
    "UserNotificationSetting",
    "UserOnCallShiftReminder",
    "UserPush",
    "UserSlack",
    "UserSMS",
    "UserTelegram",
    "UserWebhook",
    "UserWhatsApp",
];

/// Summary of rows cleaned up when a user leaves a project.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectLeaveCleanupReport {
    /// True when the user still holds at least one accepted membership in the project,
    /// so no project-wide leave clean-up was run.
    pub skipped_still_member: bool,
    /// Open `OnCallDutyPolicyTimeLog` entries closed (`endsAt = NOW()`).
    pub closed_on_call_time_logs: u64,
    /// Rows soft-deleted in `McpOAuthGrant`, `UserProjectSsoConsent`, `UserProjectSsoIdentity`.
    pub removed_project_access_rows: u64,
    /// Rows soft-deleted in on-call schedule layers, escalation rules, and active overrides.
    pub removed_on_call_assignments: u64,
    /// Personal `UserOnCallCalendarFeed` rows disabled.
    pub disabled_calendar_feeds: u64,
    /// Resource role and `*OwnerUser` rows soft-deleted.
    pub removed_resource_assignments: u64,
    /// `WorkspaceUserAuthToken` links soft-deleted.
    pub removed_workspace_links: u64,
    /// Personal notification method/rule/setting/reminder rows soft-deleted.
    pub removed_notification_rows: u64,
}

async fn soft_delete_project_user_rows(
    pool: &PgPool,
    table: &str,
    project_id: Uuid,
    user_id: Uuid,
) -> Result<u64, sqlx::Error> {
    let sql = format!(
        r#"UPDATE "{table}"
           SET "deletedAt" = NOW(), "updatedAt" = NOW()
           WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#
    );
    let res = sqlx::query(AssertSqlSafe(sql))
        .bind(project_id)
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(res.rows_affected())
}

/// Cleans up a departed user's on-call assignments, time logs, project access grants,
/// resource owner/role rows, workspace chat links, calendar feeds, and personal
/// notification settings once they hold no remaining accepted membership in `project_id`.
///
/// Mirrors Node's `TeamMemberService.onDeleteSuccess` clean-up pipeline (`#14489` #2).
pub async fn cleanup_user_on_project_leave(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
) -> Result<ProjectLeaveCleanupReport, sqlx::Error> {
    let still_member: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "TeamMember"
               WHERE "projectId" = $1
                 AND "userId" = $2
                 AND COALESCE("hasAcceptedInvitation", false) = true
                 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_one(pool)
    .await?;

    if still_member {
        return Ok(ProjectLeaveCleanupReport {
            skipped_still_member: true,
            ..ProjectLeaveCleanupReport::default()
        });
    }

    // 1. Close any open on-call time logs for this user in the project.
    let closed_on_call_time_logs = sqlx::query(
        r#"UPDATE "OnCallDutyPolicyTimeLog"
           SET "endsAt" = NOW(), "updatedAt" = NOW()
           WHERE "projectId" = $1
             AND "userId" = $2
             AND "endsAt" IS NULL
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(user_id)
    .execute(pool)
    .await?
    .rows_affected();

    let mut report = ProjectLeaveCleanupReport {
        closed_on_call_time_logs,
        ..ProjectLeaveCleanupReport::default()
    };

    // 2. Remove MCP OAuth grants, SSO consent, and SSO identity bindings.
    for table in PERSONAL_ACCESS_TABLES {
        report.removed_project_access_rows +=
            soft_delete_project_user_rows(pool, table, project_id, user_id).await?;
    }

    // 3. Remove on-call schedule layer users, escalation rule users, and active overrides,
    //    and disable the user's personal calendar feed for this project.
    report.removed_on_call_assignments += soft_delete_project_user_rows(
        pool,
        "OnCallDutyPolicyScheduleLayerUser",
        project_id,
        user_id,
    )
    .await?;
    report.removed_on_call_assignments += soft_delete_project_user_rows(
        pool,
        "OnCallDutyPolicyEscalationRuleUser",
        project_id,
        user_id,
    )
    .await?;
    report.removed_on_call_assignments += sqlx::query(
        r#"UPDATE "OnCallDutyPolicyUserOverride"
           SET "deletedAt" = NOW(), "updatedAt" = NOW()
           WHERE "projectId" = $1
             AND ("overrideUserId" = $2 OR "routeAlertsToUserId" = $2)
             AND "endsAt" > NOW()
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(user_id)
    .execute(pool)
    .await?
    .rows_affected();

    report.disabled_calendar_feeds = sqlx::query(
        r#"UPDATE "UserOnCallCalendarFeed"
           SET "isEnabled" = false, "updatedAt" = NOW()
           WHERE "projectId" = $1
             AND "userId" = $2
             AND COALESCE("isEnabled", true) = true
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(user_id)
    .execute(pool)
    .await?
    .rows_affected();

    // 4. Remove incident/episode role memberships and resource owner rows.
    for table in RESOURCE_ASSIGNMENT_TABLES {
        report.removed_resource_assignments +=
            soft_delete_project_user_rows(pool, table, project_id, user_id).await?;
    }

    // 5. Remove Slack / Microsoft Teams workspace account links for this project.
    report.removed_workspace_links =
        soft_delete_project_user_rows(pool, "WorkspaceUserAuthToken", project_id, user_id).await?;

    // 6. Remove personal notification methods, rules, settings, rollups, and shift reminders.
    for table in PERSONAL_NOTIFICATION_TABLES {
        report.removed_notification_rows +=
            soft_delete_project_user_rows(pool, table, project_id, user_id).await?;
    }

    Ok(report)
}
