//! What somebody who left a project leaves behind in it, taken away (`TeamMemberService`'s leave
//! cleanups, `ProjectLeaveAccessCleanup`, `ProjectLeaveResourceCleanup` and
//! `ProjectLeaveNotificationCleanup`).
//!
//! However somebody leaves - on their own, removed by somebody else, by SCIM, or with a team that
//! is deleted - it is the delete of their memberships that comes here (`TeamMemberHooks`), so all
//! of it ends the same way. Every row goes through the record service as OneUptime itself, so
//! what its removal by hand sets off happens here too: an on-call policy's feed says who was
//! taken off it, their on-call time ends, and a colleague they covered for is on call again.
//!
//! What cannot be taken away at once goes with the job of [`LeftProject`], which does all of it
//! again: a step that finds nothing left to do does nothing.

use super::who_left::is_out;
use super::*;
use chrono::{DateTime, Duration};
use ou_db_pg::list_order::in_list_order;
use ou_db_pg::project_sso_consents::end_links_into;
use ou_db_pg::{announce_update, DeleteBy, StepFailure, StepsLeft};
use ou_model_hooks::ScheduleRosterRefresherRelay;
use std::collections::BTreeSet;
use std::fmt::Display;

/// The owners of what does not open and close: somebody who left owns none of it any more
/// (`ProjectLeaveResourceCleanup.getOwnerUserTables`, those with no lifecycle).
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

/// Rows naming somebody on a record that opens and closes. Only an open one loses them: a
/// resolved incident keeps the record of who ran it, and who owned it.
struct LifecycleRows {
    table: &'static str,
    record_column: &'static str,
    record_table: &'static str,
    state_column: &'static str,
}

impl LifecycleRows {
    const fn new(
        table: &'static str,
        (record_column, record_table): (&'static str, &'static str),
        state_column: &'static str,
    ) -> Self {
        Self {
            table,
            record_column,
            record_table,
            state_column,
        }
    }
}

const INCIDENT_STATE: &str = "currentIncidentStateId";
const ALERT_STATE: &str = "currentAlertStateId";
const MAINTENANCE_STATE: &str = "currentScheduledMaintenanceStateId";

const EPISODE_ROLES: LifecycleRows = LifecycleRows::new(
    "IncidentEpisodeRoleMember",
    ("incidentEpisodeId", "IncidentEpisode"),
    INCIDENT_STATE,
);
const INCIDENT_ROLES: LifecycleRows =
    LifecycleRows::new("IncidentMember", ("incidentId", "Incident"), INCIDENT_STATE);

/// The owners of what opens and closes (`getOwnerUserTables`, those with a lifecycle).
const LIFECYCLE_OWNER_USER_TABLES: &[LifecycleRows] = &[
    LifecycleRows::new(
        "IncidentOwnerUser",
        ("incidentId", "Incident"),
        INCIDENT_STATE,
    ),
    LifecycleRows::new(
        "IncidentEpisodeOwnerUser",
        ("incidentEpisodeId", "IncidentEpisode"),
        INCIDENT_STATE,
    ),
    LifecycleRows::new("AlertOwnerUser", ("alertId", "Alert"), ALERT_STATE),
    LifecycleRows::new(
        "AlertEpisodeOwnerUser",
        ("alertEpisodeId", "AlertEpisode"),
        ALERT_STATE,
    ),
    LifecycleRows::new(
        "ScheduledMaintenanceOwnerUser",
        ("scheduledMaintenanceId", "ScheduledMaintenance"),
        MAINTENANCE_STATE,
    ),
];

/// What lets somebody, or a client acting for them, into a project on their own
/// (`ProjectLeaveAccessCleanup.getPersonalAccessTables`).
pub(super) const PERSONAL_ACCESS_TABLES: &[&str] = &[
    "McpOAuthGrant",
    "UserProjectSsoConsent",
    "UserProjectSsoIdentity",
];

/// How somebody hears of a project, in the order it goes: the rules before the methods they name
/// (`ProjectLeaveNotificationCleanup.getPersonalNotificationTables`). The emails still waiting to
/// be rolled up for them go too; those sent already stay, as the record of what went out.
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
    EMAIL_ROLLUP_ITEMS,
    "UserIncomingCallNumber",
    "UserOnCallShiftReminder",
];

/// The emails kept to be sent to somebody together.
const EMAIL_ROLLUP_ITEMS: &str = "UserNotificationEmailRollupItem";

/// How long a shared calendar's replaced link still answers, with an empty calendar
/// (`PREVIOUS_TOKEN_GRACE_DAYS`).
const REPLACED_CALENDAR_LINK_GRACE_DAYS: i64 = 30;

/// A schedule and the layer of it somebody is in.
type PlaceInLayer = (Option<Uuid>, Option<Uuid>);

/// What [`leave_project`] took away, for the log and the tests. Each count is as far as it got: a
/// step that fails is logged, and the next ones still run.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LeaveProjectReport {
    /// Whether they had left: nothing is taken from somebody still in one of the project's teams.
    pub ran: bool,
    pub ended_time_logs: u64,
    pub removed_access_rows: u64,
    pub removed_layer_users: u64,
    pub removed_escalation_rule_users: u64,
    pub removed_user_overrides: u64,
    /// The schedules they were in, whose on-call person is worked out again.
    pub refreshed_schedule_ids: Vec<Uuid>,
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
    match sqlx::query_scalar::<_, Uuid>(
        r#"UPDATE "OnCallDutyPolicyTimeLog"
           SET "endsAt" = now(), "updatedAt" = now(), "version" = "version" + 1
           WHERE "projectId" = $1 AND "userId" = $2 AND "teamId" = $3
             AND "endsAt" IS NULL AND "deletedAt" IS NULL
           RETURNING "_id""#,
    )
    .bind(pid)
    .bind(uid)
    .bind(tid)
    .fetch_all(pool)
    .await
    {
        Ok(ended) => {
            announce_update("OnCallDutyPolicyTimeLog", &ended, &["endsAt"]).await;
            ended.len() as u64
        }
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

/// Takes away what `user_id` leaves behind in `project_id`, once they are in none of its teams any
/// more; somebody who left one team of several keeps everything, and so does somebody who has not
/// joined it yet while an invitation to one of its teams still waits for them.
///
/// In Node's order: their own ways into the project first, then their places in its on-call
/// schedules and policies, their roles and what they own, their chat accounts - after the posts
/// about those, which may still mention them - and last how they hear of the project. Whether they
/// are still out of it is asked again before each, so somebody who joins again meanwhile keeps the
/// rest.
///
/// `rosters` works out who is on call in the schedules they were in, and tells whoever comes on
/// call; while nothing has filled it, that is left to the job that tells such changes. A step that
/// fails is said to be `left`, unless it was refused.
pub async fn leave_project(
    service: &PgService,
    rosters: &ScheduleRosterRefresherRelay,
    person: &LeftProject,
    left: &StepsLeft,
) -> LeaveProjectReport {
    let mut report = LeaveProjectReport::default();
    let Some(pool) = service.primary_pool() else {
        return report;
    };
    let leaver = Leaver {
        service,
        pool,
        user_id: person.user_id,
        project_id: person.project_id,
        had_joined: person.had_joined,
        left_at: person.at,
        left,
    };
    if !leaver.has_left().await {
        return report;
    }
    report.ran = true;
    // The links that ask them to let the project's single sign-on sign them in, before the
    // consents: one that is used at this moment leaves a consent, which goes next.
    if let Err(err) = end_links_into(pool, person.project_id, person.user_id).await {
        leaver.step_failed(
            "could not end the links that confirm its single sign-on",
            &err,
        );
    }
    for table in PERSONAL_ACCESS_TABLES {
        report.removed_access_rows += leaver.remove_own(table).await;
    }
    if !leaver.has_left().await {
        return report;
    }
    leaver.leave_on_call(rosters, &mut report).await;
    if !leaver.has_left().await {
        return report;
    }
    leaver.leave_records(&mut report).await;
    if !leaver.has_left().await {
        return report;
    }
    report.removed_workspace_tokens = leaver.remove_own("WorkspaceUserAuthToken").await;
    if !leaver.has_left().await {
        return report;
    }
    leaver.forget_how_they_are_notified(&mut report).await;
    report
}

/// Somebody who left a project, and what their cleanup reads and writes through.
struct Leaver<'a> {
    service: &'a PgService,
    pool: &'a PgPool,
    user_id: Uuid,
    project_id: Uuid,
    had_joined: bool,
    left_at: DateTime<Utc>,
    left: &'a StepsLeft,
}

impl Leaver<'_> {
    /// Whether they are still out of the project ([`is_out`]). When that cannot be read, the rest
    /// is left.
    async fn has_left(&self) -> bool {
        let has_joined: Result<Option<bool>, sqlx::Error> = sqlx::query_scalar(
            r#"SELECT bool_or("hasAcceptedInvitation") FROM "TeamMember"
                WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(self.project_id)
        .bind(self.user_id)
        .fetch_one(self.pool)
        .await;
        match has_joined {
            Ok(has_joined) => is_out(self.had_joined, has_joined),
            Err(err) => {
                self.step_failed("could not read whether they are still a member", &err);
                false
            }
        }
    }

    fn log_failure(&self, what: &str, err: &dyn Display) {
        warn!(
            project_id = %self.project_id,
            user_id = %self.user_id,
            error = %err,
            "cleaning up after somebody who left a project: {what}"
        );
    }

    /// The same of a step that is left to do, unless what it asked for was refused.
    fn step_failed(&self, what: &str, err: &impl StepFailure) {
        self.log_failure(what, err);
        self.left.leave_unless_refused(err);
    }

    /// Their rows of a table: `{ projectId, userId }`.
    fn own_rows(&self) -> Map<String, Value> {
        Map::from_iter([
            ("projectId".to_string(), json!(self.project_id.to_string())),
            ("userId".to_string(), json!(self.user_id.to_string())),
        ])
    }

    /// Deletes every row of theirs in `table_name`, and answers how many went.
    async fn remove_own(&self, table_name: &str) -> u64 {
        self.remove(table_name, self.own_rows(), root_props()).await
    }

    /// Deletes the rows of `table_name` that `query` names, and answers how many went. A failure
    /// is logged: one table that will not give its rows up keeps no other from doing so.
    async fn remove(
        &self,
        table_name: &str,
        query: Map<String, Value>,
        props: InteractionProps,
    ) -> u64 {
        match self.try_remove(table_name, query, props).await {
            Ok(removed) => removed,
            Err(err) => {
                self.step_failed(&format!("could not remove their {table_name} rows"), &err);
                0
            }
        }
    }

    async fn try_remove(
        &self,
        table_name: &str,
        query: Map<String, Value>,
        props: InteractionProps,
    ) -> Result<u64, DbError> {
        let table = self.table(table_name)?;
        // A table with nothing of theirs is not written to, and its hooks are not run.
        let held = self
            .service
            .count_by(table, query.clone(), Some(1), &root_no_hooks(), false)
            .await?;
        if held.count == 0 {
            return Ok(0);
        }
        let mut removed: u64 = 0;
        loop {
            let mut delete = DeleteBy::new(query.clone(), props.clone());
            delete.limit = LIMIT_MAX;
            let page = self.service.delete_by(table, delete).await?;
            removed = removed.saturating_add(page);
            if page < u64::from(LIMIT_MAX) {
                return Ok(removed);
            }
        }
    }

    /// Deletes the rows of `table_name` that `found` names, and answers how many went.
    async fn remove_found(&self, table_name: &str, found: Result<Vec<Uuid>, sqlx::Error>) -> u64 {
        let found = match found {
            Ok(found) => found,
            Err(err) => {
                self.step_failed(&format!("could not read their {table_name} rows"), &err);
                return 0;
            }
        };
        let mut removed: u64 = 0;
        for page in found.chunks(LIMIT_MAX as usize) {
            let ids: Vec<String> = page.iter().map(Uuid::to_string).collect();
            let query = Map::from_iter([(
                "_id".to_string(),
                json!({ "_type": "Includes", "value": ids }),
            )]);
            removed = removed.saturating_add(self.remove(table_name, query, root_props()).await);
        }
        removed
    }

    fn table(&self, name: &str) -> Result<&'static PgTableDescriptor, DbError> {
        find_table(name).ok_or_else(|| DbError::NotFound(name.to_string()))
    }

    /// Their places in the project's on-call schedules and policies
    /// (`cleanupOnCallAssignmentsForUserLeavingProject`).
    async fn leave_on_call(
        &self,
        rosters: &ScheduleRosterRefresherRelay,
        report: &mut LeaveProjectReport,
    ) {
        report.ended_time_logs = self.end_time_logs().await;
        let mut schedules = BTreeSet::new();
        report.removed_layer_users = self.leave_layers(&mut schedules).await;
        report.removed_escalation_rule_users =
            self.remove_own("OnCallDutyPolicyEscalationRuleUser").await;
        report.removed_user_overrides = self.leave_overrides().await;
        // Once nothing puts them on call any more: worked out earlier, a roster could still name
        // them.
        self.refresh_rosters(rosters, schedules, report).await;
        report.personal_feed_disabled = self.turn_off_their_calendar().await;
        if self.had_joined {
            for table_name in [
                "OnCallDutyPolicyScheduleCalendarFeed",
                "ProjectOnCallCalendarFeed",
            ] {
                match self.renew_shared_calendar_links(table_name).await {
                    Ok(renewed) => report.rotated_shared_feeds += renewed,
                    Err(err) => self
                        .step_failed(&format!("could not renew the links of {table_name}"), &err),
                }
            }
        }
    }

    /// Ends whatever on-call time of theirs is still open.
    async fn end_time_logs(&self) -> u64 {
        let ended = sqlx::query_scalar::<_, Uuid>(
            r#"UPDATE "OnCallDutyPolicyTimeLog"
               SET "endsAt" = now(), "updatedAt" = now(), "version" = "version" + 1
               WHERE "projectId" = $1 AND "userId" = $2
                 AND "endsAt" IS NULL AND "deletedAt" IS NULL
               RETURNING "_id""#,
        )
        .bind(self.project_id)
        .bind(self.user_id)
        .fetch_all(self.pool)
        .await;
        match ended {
            Ok(ended) => {
                self.service
                    .announce_update("OnCallDutyPolicyTimeLog", &ended, &["endsAt"])
                    .await;
                ended.len() as u64
            }
            Err(err) => {
                self.step_failed("could not end their on-call time", &err);
                0
            }
        }
    }

    /// Takes them out of every schedule layer, closes the gaps they leave in the layers' order,
    /// and adds the schedules they were in to `schedules`. Without the layer's own hooks: those
    /// would work a schedule's roster out before the overrides that name them are gone, and again
    /// for each place in it.
    async fn leave_layers(&self, schedules: &mut BTreeSet<Uuid>) -> u64 {
        const TABLE: &str = "OnCallDutyPolicyScheduleLayerUser";
        let places = sqlx::query_as::<_, PlaceInLayer>(
            r#"SELECT DISTINCT "onCallDutyPolicyScheduleId", "onCallDutyPolicyScheduleLayerId"
               FROM "OnCallDutyPolicyScheduleLayerUser"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(self.project_id)
        .bind(self.user_id)
        .fetch_all(self.pool)
        .await;
        let places = match places {
            Ok(places) => places,
            Err(err) => {
                self.step_failed("could not read which on-call schedules they are in", &err);
                return 0;
            }
        };
        let removed = self.remove(TABLE, self.own_rows(), root_no_hooks()).await;
        schedules.extend(places.iter().filter_map(|(schedule, _)| *schedule));
        let layers: BTreeSet<Uuid> = places.iter().filter_map(|(_, layer)| *layer).collect();
        for layer in layers {
            let renumbered = sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"WITH ranked AS (
                     SELECT "_id", ROW_NUMBER() OVER (ORDER BY {}) AS rn
                     FROM "{TABLE}"
                     WHERE "onCallDutyPolicyScheduleLayerId" = $1 AND "deletedAt" IS NULL
                   )
                   UPDATE "{TABLE}" AS t
                   SET "order" = ranked.rn::int, "updatedAt" = now()
                   FROM ranked
                   WHERE t."_id" = ranked."_id" AND t."order" IS DISTINCT FROM ranked.rn::int"#,
                in_list_order(TABLE)
            )))
            .bind(layer)
            .execute(self.pool)
            .await;
            if let Err(err) = renumbered {
                // Who is left stays in their order, with a gap in its numbers.
                self.log_failure(
                    "could not renumber who is left in an on-call schedule layer",
                    &err,
                );
            }
        }
        removed
    }

    /// Takes them out of the overrides still to come or running, both those that send their pages
    /// to somebody and those that send somebody's pages to them; what has ended is history, and
    /// stays. In one delete: its hooks work out who is on call once none of them is left.
    async fn leave_overrides(&self) -> u64 {
        let found = sqlx::query_scalar(
            r#"SELECT "_id" FROM "OnCallDutyPolicyUserOverride"
               WHERE "projectId" = $1 AND ("overrideUserId" = $2 OR "routeAlertsToUserId" = $2)
                 AND "endsAt" > now() AND "deletedAt" IS NULL"#,
        )
        .bind(self.project_id)
        .bind(self.user_id)
        .fetch_all(self.pool)
        .await;
        self.remove_found("OnCallDutyPolicyUserOverride", found)
            .await
    }

    /// Works out who is on call in each of `schedules`, and in any other that still names them.
    ///
    /// Whoever comes on call is told as the new roster is stored, and only when it differs from
    /// the stored one. So while there is no `rosters` to do both, the stored one is left as it is
    /// and the schedule is marked due for the job that does, which runs every minute.
    async fn refresh_rosters(
        &self,
        rosters: &ScheduleRosterRefresherRelay,
        mut schedules: BTreeSet<Uuid>,
        report: &mut LeaveProjectReport,
    ) {
        schedules.extend(self.rosters_naming_them().await);
        report.refreshed_schedule_ids = schedules.into_iter().collect();
        if report.refreshed_schedule_ids.is_empty() {
            return;
        }
        if let Some(refresher) = rosters.get() {
            for schedule in &report.refreshed_schedule_ids {
                refresher
                    .refresh_schedule(self.project_id, *schedule, &[self.user_id])
                    .await;
            }
            // It answers nothing: one that names them still could not be worked out.
            if !self.rosters_naming_them().await.is_empty() {
                self.left.leave();
            }
            return;
        }
        // The version is what the on-call calendars are kept under: they show the change now.
        let marked = sqlx::query(
            r#"UPDATE "OnCallDutyPolicySchedule"
               SET "rosterRefreshDueAt" = now(), "updatedAt" = now(),
                   "shiftConfigVersion" = "shiftConfigVersion" + 1
               WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
        )
        .bind(&report.refreshed_schedule_ids)
        .execute(self.pool)
        .await;
        if let Err(err) = marked {
            self.step_failed("could not have on-call rosters worked out again", &err);
        }
    }

    /// The schedules whose stored roster has them on call now or next, or that of a policy.
    async fn rosters_naming_them(&self) -> Vec<Uuid> {
        let found: Result<Vec<Uuid>, sqlx::Error> = sqlx::query_scalar(
            r#"SELECT schedule."_id" FROM "OnCallDutyPolicySchedule" schedule
               WHERE schedule."projectId" = $1 AND schedule."deletedAt" IS NULL
                 AND (schedule."currentUserIdOnRoster" = $2 OR schedule."nextUserIdOnRoster" = $2
                      OR EXISTS (SELECT 1 FROM "ou_policy_rosters" own
                                 WHERE own."schedule_id" = schedule."_id"
                                   AND (own."current_user_id" = $2 OR own."next_user_id" = $2)))"#,
        )
        .bind(self.project_id)
        .bind(self.user_id)
        .fetch_all(self.pool)
        .await;
        found.unwrap_or_else(|err| {
            self.step_failed("could not read which on-call rosters name them", &err);
            Vec::new()
        })
    }

    /// Turns their own on-call calendar off, so what subscribed to it empties itself; it is not
    /// deleted. Answers whether there was one to turn off.
    async fn turn_off_their_calendar(&self) -> bool {
        let turned_off = async {
            let mut query = self.own_rows();
            query.insert("isEnabled".to_string(), json!(true));
            let data = PgRow::from_iter([("isEnabled".to_string(), json!(false))]);
            let table = self.table("UserOnCallCalendarFeed")?;
            self.service
                .update_by(table, UpdateBy::new(query, data, root_props()))
                .await
        };
        match turned_off.await {
            Ok(turned_off) => turned_off > 0,
            Err(err) => {
                self.step_failed("could not turn their on-call calendar off", &err);
                false
            }
        }
    }

    /// Gives the shared on-call calendars of `table_name` that ask for it a new link when a member
    /// leaves, who may have kept the old one (`rotateFeedsForMemberLeave`). The old link serves an
    /// empty calendar for a while, so whoever still subscribes to it sees it end. A link that is
    /// newer than their leaving they never had, and it stays. Answers how many were renewed.
    async fn renew_shared_calendar_links(&self, table_name: &str) -> Result<u64, DbError> {
        let table = self.table(table_name)?;
        let query = Map::from_iter([
            ("projectId".to_string(), json!(self.project_id.to_string())),
            ("isEnabled".to_string(), json!(true)),
            ("rotateWhenMemberLeaves".to_string(), json!(true)),
        ]);
        let select = Map::from_iter([
            ("_id".to_string(), json!(true)),
            ("tokenHash".to_string(), json!(true)),
            ("rotatedAt".to_string(), json!(true)),
        ]);
        let feeds = self
            .service
            .find_by(
                table,
                query,
                Some(&select),
                None,
                0,
                LIMIT_MAX,
                &root_no_hooks(),
                false,
            )
            .await?;
        let mut renewed: u64 = 0;
        for feed in feeds.rows {
            let Some(feed_id) = feed
                .get("_id")
                .and_then(ou_db_pg::relation_id::read)
                .and_then(|id| Uuid::parse_str(&id).ok())
            else {
                continue;
            };
            let renewed_at = feed
                .get("rotatedAt")
                .and_then(Value::as_str)
                .and_then(|at| DateTime::parse_from_rfc3339(at).ok());
            // A record's dates are read to the millisecond.
            if renewed_at.is_some_and(|at| at.timestamp_millis() >= self.left_at.timestamp_millis())
            {
                continue;
            }
            let (token, token_hash, token_hint) = mint_calendar_feed_token();
            let now = Utc::now();
            let replaced = feed
                .get("tokenHash")
                .and_then(Value::as_str)
                .filter(|hash| !hash.is_empty());
            let until = now + Duration::days(REPLACED_CALENDAR_LINK_GRACE_DAYS);
            let data = PgRow::from_iter([
                ("token".to_string(), json!(token)),
                ("tokenHash".to_string(), json!(token_hash)),
                ("tokenHint".to_string(), json!(token_hint)),
                ("rotatedAt".to_string(), json!(now.to_rfc3339())),
                ("previousTokenHash".to_string(), json!(replaced)),
                (
                    "previousTokenExpiresAt".to_string(),
                    json!(replaced.map(|_| until.to_rfc3339())),
                ),
            ]);
            let link: &'static [&'static str] = &["tokenHint", "rotatedAt"];
            let before = self.service.row_for_audit_log(table, feed_id, link).await;
            match self
                .service
                .update_one_by_id(table, feed_id, data, None, &root_props())
                .await
            {
                Ok(written) => {
                    renewed = renewed.saturating_add(written);
                    // OneUptime's own change, of columns no entry holds by itself.
                    let of = (feed_id, self.project_id);
                    self.service
                        .record_change_since(table, of, before, link, &root_props())
                        .await;
                }
                Err(err) => {
                    self.step_failed(
                        "could not renew the link of a shared on-call calendar",
                        &err,
                    );
                }
            }
        }
        Ok(renewed)
    }

    /// Their roles on open incidents and episodes, and whatever they own
    /// (`ProjectLeaveResourceCleanup.cleanupForUserLeavingProject`).
    async fn leave_records(&self, report: &mut LeaveProjectReport) {
        let incident_states =
            self.open_states(open_incident_state_ids(self.pool, self.project_id).await);
        let alert_states = self.open_states(open_alert_state_ids(self.pool, self.project_id).await);
        let maintenance_states = self
            .open_states(open_scheduled_maintenance_state_ids(self.pool, self.project_id).await);
        // An episode's roles first: one taken off an episode comes off its incidents with it.
        report.removed_open_incident_episode_roles = self
            .remove_from_open(&EPISODE_ROLES, &incident_states)
            .await;
        report.removed_open_incident_roles = self
            .remove_from_open(&INCIDENT_ROLES, &incident_states)
            .await;
        for rows in LIFECYCLE_OWNER_USER_TABLES {
            let open_states = match rows.state_column {
                ALERT_STATE => &alert_states,
                MAINTENANCE_STATE => &maintenance_states,
                _ => &incident_states,
            };
            report.removed_owner_user_rows += self.remove_from_open(rows, open_states).await;
        }
        for table in UNCONDITIONAL_OWNER_USER_TABLES {
            report.removed_owner_user_rows += self.remove_own(table).await;
        }
    }

    /// The states a record is open in, or none when they cannot be read: then nothing is known to
    /// be open, and what names them stays.
    fn open_states(&self, read: Result<Vec<Uuid>, sqlx::Error>) -> Vec<Uuid> {
        read.unwrap_or_else(|err| {
            self.step_failed("could not read which states count as open", &err);
            Vec::new()
        })
    }

    /// Deletes their `rows` on the records in one of `open_states`, and answers how many went.
    async fn remove_from_open(&self, rows: &LifecycleRows, open_states: &[Uuid]) -> u64 {
        if open_states.is_empty() {
            return 0;
        }
        let LifecycleRows {
            table,
            record_column,
            record_table,
            state_column,
        } = rows;
        let sql = format!(
            r#"SELECT named."_id" FROM "{table}" named
               INNER JOIN "{record_table}" record ON record."_id" = named."{record_column}"
               WHERE named."projectId" = $1 AND named."userId" = $2 AND named."deletedAt" IS NULL
                 AND record."projectId" = $1 AND record."{state_column}" = ANY($3)
                 AND record."deletedAt" IS NULL"#
        );
        let found = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(self.project_id)
            .bind(self.user_id)
            .bind(open_states)
            .fetch_all(self.pool)
            .await;
        self.remove_found(table, found).await
    }

    /// Their notification rules, methods and settings, and the emails still waiting for them
    /// (`removePersonalNotificationSettings`): nothing of the project reaches them through these,
    /// and joining again starts from the defaults.
    async fn forget_how_they_are_notified(&self, report: &mut LeaveProjectReport) {
        for table in PERSONAL_NOTIFICATION_TABLES {
            let mut query = self.own_rows();
            if *table == EMAIL_ROLLUP_ITEMS {
                query.insert("sentAt".to_string(), json!({ "_type": "IsNull" }));
            }
            report.removed_notification_rows += self.remove(table, query, root_props()).await;
        }
    }
}

#[cfg(test)]
mod schema_guard_tests {
    use super::*;
    use ou_schema_ir::pg_tables;

    #[test]
    fn owner_user_tables_cover_every_owner_user_model_in_schema() {
        let unconditional: BTreeSet<&str> =
            UNCONDITIONAL_OWNER_USER_TABLES.iter().copied().collect();
        let lifecycle: BTreeSet<&str> = LIFECYCLE_OWNER_USER_TABLES
            .iter()
            .map(|row| row.table)
            .collect();
        assert_eq!(
            unconditional.len(),
            UNCONDITIONAL_OWNER_USER_TABLES.len(),
            "duplicate in UNCONDITIONAL_OWNER_USER_TABLES"
        );
        assert_eq!(
            lifecycle.len(),
            LIFECYCLE_OWNER_USER_TABLES.len(),
            "duplicate in LIFECYCLE_OWNER_USER_TABLES"
        );
        assert!(
            unconditional.is_disjoint(&lifecycle),
            "table in both UNCONDITIONAL_OWNER_USER_TABLES and LIFECYCLE_OWNER_USER_TABLES"
        );

        let schema_owner_users: BTreeSet<&str> = pg_tables()
            .iter()
            .map(|t| t.table_name)
            .filter(|name| name.ends_with("OwnerUser"))
            .collect();
        let covered: BTreeSet<&str> = unconditional.union(&lifecycle).copied().collect();
        assert_eq!(
            covered, schema_owner_users,
            "leave_project owner-user cleanup lists are missing an *OwnerUser table"
        );
    }

    #[test]
    fn personal_leave_tables_cover_every_project_scoped_user_model() {
        // Project-scoped `User*` tables intentionally handled separately or retained as audit/history:
        // - `UserOnCallCalendarFeed`: disabled separately by `personal_feed_disabled`.
        // - `UserNotificationEmailRollupBatch`, `UserOnCallLog`, `UserOnCallLogTimeline`,
        //   `UserOnCallShiftReminderLog`: historical delivery/escalation logs kept after leaving.
        const KEPT_OR_SEPARATELY_HANDLED: &[&str] = &[
            "UserNotificationEmailRollupBatch",
            "UserOnCallCalendarFeed",
            "UserOnCallLog",
            "UserOnCallLogTimeline",
            "UserOnCallShiftReminderLog",
        ];

        let mut covered: BTreeSet<&str> = BTreeSet::new();
        for &t in PERSONAL_NOTIFICATION_TABLES
            .iter()
            .chain(PERSONAL_ACCESS_TABLES.iter())
            .chain(KEPT_OR_SEPARATELY_HANDLED.iter())
        {
            if t.starts_with("User") {
                assert!(
                    covered.insert(t),
                    "duplicate User* table {t} in leave_project"
                );
            }
        }

        let schema_user_project_tables: BTreeSet<&str> = pg_tables()
            .iter()
            .filter(|t| t.table_name.starts_with("User") && t.find_column("projectId").is_some())
            .map(|t| t.table_name)
            .collect();
        assert_eq!(
            covered, schema_user_project_tables,
            "leave_project personal cleanup lists are out of step with project-scoped User* tables"
        );
    }
}
