//! Default project seeding for Cloud Marketplace-provisioned projects.

use ou_auth::member_set_up::NewMember;
use uuid::Uuid;

/// Seeds all default project teams, permissions, creator membership, monitor/incident/alert/
/// maintenance/postmortem/security-case states, severities, priorities, and roles inside `tx`
/// matching Node's `ProjectService.onCreateSuccess` (`#14486` #1).
pub(super) async fn seed_marketplace_project_defaults(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    project_id: Uuid,
    owner_user_id: Uuid,
) -> Result<(), sqlx::Error> {
    seed_default_teams_and_monitor_statuses(tx, project_id, owner_user_id).await?;
    seed_incident_and_alert_defaults(tx, project_id).await?;
    seed_maintenance_postmortem_and_role_defaults(tx, project_id).await?;
    seed_security_case_defaults(tx, project_id).await?;
    Ok(())
}

async fn seed_default_teams_and_monitor_statuses(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    project_id: Uuid,
    owner_user_id: Uuid,
) -> Result<(), sqlx::Error> {
    type DefaultTeamSeed<'a> = (&'a str, &'a str, &'a str, &'a str, bool, bool, bool, bool);
    let default_teams: [DefaultTeamSeed<'_>; 3] = [
        (
            "Owners",
            "owners",
            "This team is for Project Owners. Adding team members to this team will give them root level permissions.",
            "ProjectOwner",
            true,
            false,
            false,
            false,
        ),
        (
            "Admin",
            "admin",
            "This team is for Project Admins. Admins can invite members to any team and create project resources.",
            "ProjectAdmin",
            false,
            false,
            false,
            false,
        ),
        (
            "Members",
            "members",
            "This team is for project members. Members can interact with any project resources like monitors, incidents, etc.",
            "ProjectMember",
            false,
            true,
            true,
            true,
        ),
    ];
    for (name, slug_prefix, desc, perm, needs_one, perms_ed, team_del, team_ed) in default_teams {
        let team_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Team" (
                   "_id", "version", "projectId", "name", "slug", "description",
                   "shouldHaveAtLeastOneMember", "isPermissionsEditable",
                   "isTeamDeleteable", "isTeamEditable", "createdByActorType"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, 'System')"#,
        )
        .bind(team_id)
        .bind(project_id)
        .bind(name)
        .bind(format!("{slug_prefix}-{}", team_id.simple()))
        .bind(desc)
        .bind(needs_one)
        .bind(perms_ed)
        .bind(team_del)
        .bind(team_ed)
        .execute(&mut **tx)
        .await?;

        sqlx::query(
            r#"INSERT INTO "TeamPermission" (
                   "_id", "version", "teamId", "projectId", "permission", "isBlockPermission",
                   "createdByActorType"
               )
               VALUES ($1, 1, $2, $3, $4, false, 'System')"#,
        )
        .bind(Uuid::new_v4())
        .bind(team_id)
        .bind(project_id)
        .bind(perm)
        .execute(&mut **tx)
        .await?;

        if name == "Owners" {
            sqlx::query(
                r#"INSERT INTO "TeamMember" (
                       "_id", "version", "teamId", "projectId", "userId",
                       "hasAcceptedInvitation", "invitationAcceptedAt", "createdByActorType"
                   )
                   VALUES ($1, 1, $2, $3, $4, true, NOW(), 'System')"#,
            )
            .bind(Uuid::new_v4())
            .bind(team_id)
            .bind(project_id)
            .bind(owner_user_id)
            .execute(&mut **tx)
            .await?;
            // `NewProjects::complete` sets them up, once the purchase pays for the project.
            NewMember::creator(project_id, owner_user_id)
                .queue_for_creator_on(&mut *tx)
                .await?;
        }
    }

    for (name, desc, color, priority, is_op, is_off) in [
        (
            "Operational",
            "Monitor operating normally",
            "#2ab57d",
            1i32,
            true,
            false,
        ),
        (
            "Degraded",
            "Monitor is operating at reduced performance.",
            "#ffbf53",
            2i32,
            false,
            false,
        ),
        (
            "Offline",
            "Monitor is offline.",
            "#fd625e",
            3i32,
            false,
            true,
        ),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" (
                   "_id", "version", "projectId", "name", "slug", "description",
                   "color", "priority", "isOperationalState", "isOfflineState", "createdByActorType"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, 'System')"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("ms-{}", id.simple()))
        .bind(desc)
        .bind(color)
        .bind(priority)
        .bind(is_op)
        .bind(is_off)
        .execute(&mut **tx)
        .await?;
    }

    Ok(())
}

async fn seed_incident_and_alert_defaults(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    project_id: Uuid,
) -> Result<(), sqlx::Error> {
    for (name, desc, color, order, is_created, is_ack, is_resolved) in [
        (
            "Identified",
            "When an incident is created, it belongs to this state",
            "#fd625e",
            1i16,
            true,
            false,
            false,
        ),
        (
            "Acknowledged",
            "When an incident is acknowledged, it belongs to this state.",
            "#ffbf53",
            2i16,
            false,
            true,
            false,
        ),
        (
            "Resolved",
            "When an incident is resolved, it belongs to this state.",
            "#2ab57d",
            3i16,
            false,
            false,
            true,
        ),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentState" (
                   "_id", "version", "projectId", "name", "slug", "description",
                   "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState",
                   "createdByActorType"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'System')"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("is-{}", id.simple()))
        .bind(desc)
        .bind(color)
        .bind(order)
        .bind(is_created)
        .bind(is_ack)
        .bind(is_resolved)
        .execute(&mut **tx)
        .await?;

        sqlx::query(
            r#"INSERT INTO "AlertState" (
                   "_id", "version", "projectId", "name", "description",
                   "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState",
                   "createdByActorType"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, 'System')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(name)
        .bind(desc.replace("incident", "alert"))
        .bind(color)
        .bind(order)
        .bind(is_created)
        .bind(is_ack)
        .bind(is_resolved)
        .execute(&mut **tx)
        .await?;
    }

    for (name, desc, color, order) in [
        (
            "Critical Incident",
            "Issues causing very high impact to customers. Immediate response is required. Examples include a full outage, or a data breach.",
            "#b70400",
            1i16,
        ),
        (
            "Major Incident",
            "Issues causing significant impact. Immediate response is usually required. We might have some workarounds that mitigate the impact on customers. Examples include an important sub-system failing.",
            "#fd625e",
            2i16,
        ),
        (
            "Minor Incident",
            "Issues with low impact, which can usually be handled within working hours. Most customers are unlikely to notice any problems. Examples include a slight drop in application performance.",
            "#ffbf53",
            3i16,
        ),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" (
                   "_id", "version", "projectId", "name", "slug", "description", "color", "order",
                   "createdByActorType"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'System')"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("isev-{}", id.simple()))
        .bind(desc)
        .bind(color)
        .bind(order)
        .execute(&mut **tx)
        .await?;
    }

    for (name, desc, color, order) in [
        (
            "High",
            "Issues causing very high impact to customers. Immediate attention is required.",
            "#b70400",
            1i16,
        ),
        (
            "Low",
            "Issues causing low impact to customers.",
            "#ffbf53",
            2i16,
        ),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AlertSeverity" (
                   "_id", "version", "projectId", "name", "slug", "description", "color", "order",
                   "createdByActorType"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'System')"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("asev-{}", id.simple()))
        .bind(desc)
        .bind(color)
        .bind(order)
        .execute(&mut **tx)
        .await?;
    }

    Ok(())
}

async fn seed_maintenance_postmortem_and_role_defaults(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    project_id: Uuid,
) -> Result<(), sqlx::Error> {
    for (name, desc, color, order, is_sched, is_ongoing, is_ended, is_resolved) in [
        (
            "Scheduled",
            "When an event is scheduled, it belongs to this state",
            "#000000",
            1i16,
            true,
            false,
            false,
            false,
        ),
        (
            "Ongoing",
            "When an event is ongoing, it belongs to this state.",
            "#ffbf53",
            2i16,
            false,
            true,
            false,
            false,
        ),
        (
            "Ended",
            "Maintenance events switch to this state when they end.",
            "#4A4A4A",
            3i16,
            false,
            false,
            true,
            false,
        ),
        (
            "Completed",
            "When an event is completed, it belongs to this state.",
            "#2ab57d",
            4i16,
            false,
            false,
            false,
            true,
        ),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceState" (
                   "_id", "version", "projectId", "name", "slug", "description", "color", "order",
                   "isScheduledState", "isOngoingState", "isEndedState", "isResolvedState",
                   "createdByActorType"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 'System')"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("sms-{}", id.simple()))
        .bind(desc)
        .bind(color)
        .bind(order)
        .bind(is_sched)
        .bind(is_ongoing)
        .bind(is_ended)
        .bind(is_resolved)
        .execute(&mut **tx)
        .await?;
    }

    for (name, desc, color, order, not_started, draft, completed) in [
        (
            "Not Started",
            "Nobody has written this postmortem yet.",
            "#6b7280",
            1i16,
            true,
            false,
            false,
        ),
        (
            "Draft",
            "The postmortem is being written.",
            "#ffbf53",
            2i16,
            false,
            true,
            false,
        ),
        (
            "Completed",
            "The postmortem is written and done.",
            "#2ab57d",
            3i16,
            false,
            false,
            true,
        ),
        (
            "Not Needed",
            "This incident does not need a postmortem.",
            "#c2c2c2",
            4i16,
            false,
            false,
            false,
        ),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentPostmortemStatus" (
                   "_id", "version", "projectId", "name", "slug", "description", "color", "order",
                   "isNotStartedStatus", "isDraftStatus", "isCompletedStatus", "createdByActorType"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'System')"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("ips-{}", id.simple()))
        .bind(desc)
        .bind(color)
        .bind(order)
        .bind(not_started)
        .bind(draft)
        .bind(completed)
        .execute(&mut **tx)
        .await?;
    }

    let role_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentRole" (
               "_id", "version", "projectId", "name", "slug", "description",
               "color", "roleIcon", "isPrimaryRole", "isDeleteable", "createdByActorType"
           )
           VALUES ($1, 1, $2, 'Incident Commander', $3, $4, '#a855f7', 'ShieldCheck', true, false, 'System')"#,
    )
    .bind(role_id)
    .bind(project_id)
    .bind(format!("ir-{}", role_id.simple()))
    .bind("Primary decision maker during an incident. Responsible for coordinating the response and making final decisions.")
    .execute(&mut **tx)
    .await?;

    Ok(())
}

async fn seed_security_case_defaults(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    project_id: Uuid,
) -> Result<(), sqlx::Error> {
    for (name, desc, color, order, is_crit, is_high, is_med, is_low, is_info, ack_m, cont_m) in [
        (
            "Critical",
            "An active attack or a confirmed breach. Respond immediately.",
            "#fd625e",
            1i16,
            true,
            false,
            false,
            false,
            false,
            Some(15i32),
            Some(240i32),
        ),
        (
            "High",
            "Likely malicious. Look into it as soon as you can.",
            "#f1734f",
            2i16,
            false,
            true,
            false,
            false,
            false,
            Some(60i32),
            Some(1440i32),
        ),
        (
            "Medium",
            "Suspicious, or of unknown weight. Look into it today.",
            "#ffbf53",
            3i16,
            false,
            false,
            true,
            false,
            false,
            Some(720i32),
            Some(4320i32),
        ),
        (
            "Low",
            "Unlikely to be harmful, but worth a look.",
            "#3686be",
            4i16,
            false,
            false,
            false,
            true,
            false,
            Some(1440i32),
            Some(10080i32),
        ),
        (
            "Informational",
            "For the record. Nothing needs to be done.",
            "#6b7280",
            5i16,
            false,
            false,
            false,
            false,
            true,
            None,
            None,
        ),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityCasePriority" (
                   "_id", "version", "projectId", "name", "slug", "description", "color", "order",
                   "isCriticalPriority", "isHighPriority", "isMediumPriority",
                   "isLowPriority", "isInformationalPriority",
                   "acknowledgeWithinInMinutes", "containWithinInMinutes", "createdByActorType"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, 'System')"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("scp-{}", id.simple()))
        .bind(desc)
        .bind(color)
        .bind(order)
        .bind(is_crit)
        .bind(is_high)
        .bind(is_med)
        .bind(is_low)
        .bind(is_info)
        .bind(ack_m)
        .bind(cont_m)
        .execute(&mut **tx)
        .await?;
    }

    for (name, desc, color, order, is_new, is_ack, is_cont, is_closed) in [
        (
            "New",
            "Nobody has looked at it yet.",
            "#fd625e",
            1i16,
            true,
            false,
            false,
            false,
        ),
        (
            "Investigating",
            "Someone is working out what happened.",
            "#ffbf53",
            2i16,
            false,
            true,
            false,
            false,
        ),
        (
            "Contained",
            "The threat can no longer do harm; the cleanup is still to do.",
            "#3686be",
            3i16,
            false,
            false,
            true,
            false,
        ),
        (
            "Closed",
            "Done, with a verdict on what it was.",
            "#2ab57d",
            4i16,
            false,
            false,
            false,
            true,
        ),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityCaseStatus" (
                   "_id", "version", "projectId", "name", "slug", "description", "color", "order",
                   "isNewStatus", "isAcknowledgedStatus", "isContainedStatus", "isClosedStatus",
                   "createdByActorType"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 'System')"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("scs-{}", id.simple()))
        .bind(desc)
        .bind(color)
        .bind(order)
        .bind(is_new)
        .bind(is_ack)
        .bind(is_cont)
        .bind(is_closed)
        .execute(&mut **tx)
        .await?;
    }

    Ok(())
}
