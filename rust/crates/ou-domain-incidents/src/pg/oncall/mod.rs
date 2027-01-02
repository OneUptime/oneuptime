//! [`OnCallStore`] over Node's tables: on-call duty policies, their escalation rules,
//! schedules and their layers, overrides, time logs, teams, paging ladders, holiday
//! calendars, and the runs of a policy (`OnCallDutyPolicyExecutionLog`), their timelines,
//! and each person's page (`UserOnCallLog`) and its notifications (`UserOnCallLogTimeline`).

mod acknowledge_record;
mod execution_logs;
mod holiday_calendars;
mod page_messages;
mod paging_ladder;
mod policies_schedules;
mod readiness_ladder;
mod rows;

pub(crate) use policies_schedules::{
    get_schedule_ids_off_on_holiday_calendars, mark_schedules_for_roster_refresh,
    mark_schedules_off_on_holiday_calendars,
};
pub(crate) use readiness_ladder::{mask_identifier, MaskedIdentifierKind};
pub(crate) use rows::rotation_of;

pub(super) use super::{
    decode, decode_all, decode_readable, failed, fit, id_to_write, ids_to_write, optional_id,
    uuid_of, IN_ORDER, ROW_UNREADABLE_MESSAGE, SYSTEM_ACTOR,
};
pub(super) use crate::escalation::{
    ExecutionLogRecord, ExecutionLogTimelineRecord, OnCallDutyPolicyStatus, RunPlace, TestedKind,
    TriggeredRecordKind, UserNotificationExecutionStatus, UserOnCallLogRecord,
    UserOnCallLogTimelineRecord, PASSED_ON_FROM_MESSAGE, PASSED_ON_STATUS_MESSAGE,
    PASS_ON_MOVES_ON_FROM,
};
use crate::hooks::PagedByPolicy;
use crate::on_their_way;
pub(super) use crate::paging_feed::{PagingFeed, RunFeedNews};
use crate::policy_runs::execute_pending::RecordLifecycleState;
pub(super) use crate::readiness::{
    refused_by_recipient, ReadinessFacts, SentPage, Standing, JUDGED_CHANNELS, PAGES_JUDGED,
};
pub(super) use crate::schedule_math::{
    DailyRestriction, DayOfWeek, HolidayDates, LayerConfig, RestrictionTimes, RestrictionType,
    RotationInterval, RotationUnit, ScheduleLayersSaveUtil, ScheduleLayersState,
    ScheduleRosterSnapshot, UserOverrideRecord, WallClockTime, WeeklyRestriction,
};
pub(super) use crate::state::{
    schedule_layers_state_of, DomainError, EscalationRuleRecord, FireDrillRecord,
    HolidayCalendarRead, HolidayCalendarRecord, OnCallPolicyRecord, OnCallRuleKind,
    OnCallRuleRecord, OnCallRuleWhenToPage, OnCallScheduleRecord, OnCallStore, OnCallTimeLogRecord,
    PageMessage, PagingLadderKeepCard, PagingLadderSaveResult, PagingLadderSaveStep,
    PagingLadderStep, PagingPolicy, PersonInWords, ProjectReadinessSettings,
    ReadinessCoverageCellRecord, ReadinessMethodRecord, StoredScheduleLayer,
    StoredScheduleLayerUser, StoredUserOverride, TeamRecord, TestPagePreviewRuleMethod,
    TestPageUserPagingRules, UserProfileSummary, UserReadinessProfile,
    SCHEDULE_LAYERS_CONFLICT_MESSAGE,
};
pub(super) use async_trait::async_trait;
pub(super) use chrono::{DateTime, Datelike, Duration, NaiveDate, Offset, TimeZone, Timelike, Utc};
pub(super) use ou_db_pg::enterprise_features::{
    custom_channels_are_active, CommunityEditionFeatures, EnterpriseFeatures,
};
pub(super) use ou_db_pg::milestones::{
    is_notification_delivered_status, ActivationMilestone, ProjectMilestones,
};
#[cfg(any(test, feature = "testing"))]
#[cfg(any(test, feature = "testing"))]
use ou_db_pg::AccessChangeRelay;
pub(super) use ou_db_pg::{announce_update, announce_upsert, Slug};
use ou_notifications::project_telephony::own_telephony;
pub(super) use ou_tz::Tz;
pub(super) use parking_lot::RwLock;
pub(super) use serde::Deserialize;
pub(super) use serde_json::{json, Value};
pub(super) use sqlx::{PgExecutor, PgPool, Postgres, Row, Transaction};
pub(super) use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
pub(super) use std::sync::atomic::{AtomicU64, Ordering};
pub(super) use std::sync::Arc;
pub(super) use uuid::Uuid;

use rows::*;

/// The mask token used by Node's `OnCallReadinessService.IDENTIFIER_MASK`.
pub(super) const IDENTIFIER_MASK: &str = "•••";

/// How many trailing digits of a phone number are revealed by `mask_identifier`.
pub(super) const REVEALED_PHONE_DIGITS: usize = 4;

/// The row the server's settings are saved in (`ObjectID.getZeroObjectID()`).
pub(super) const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();

/// How long Node holds a schedule's change before its workers tell it
/// (`ScheduleLayerChanges.QUIET_PERIOD_IN_SECONDS`).
pub(super) const LAYER_CHANGE_QUIET_SECONDS: i64 = 30;

/// The Monday of the week a layer's restriction times are written in. Node keeps each time
/// of day as a moment read on the schedule's clock (`RestrictionTimes`), and puts each end
/// of a weekly window on the day its moment falls on there, whatever day the window names
/// (`WeeklyWindowDays.readWindowOnClock`): so each end is written on the day it names. No
/// zone's clock changes that week, so a moment is on the clock at the time it was written.
pub(super) const RESTRICTION_WEEK: (i32, u32, u32) = (2026, 1, 5);

/// The days of the week from Monday, as a moment's weekday counts them.
pub(super) const DAYS_FROM_MONDAY: [DayOfWeek; 7] = [
    DayOfWeek::Monday,
    DayOfWeek::Tuesday,
    DayOfWeek::Wednesday,
    DayOfWeek::Thursday,
    DayOfWeek::Friday,
    DayOfWeek::Saturday,
    DayOfWeek::Sunday,
];

/// The rule types a paging ladder is written as (`PagingLadderService`'s `LADDER_RULE_TYPES`).
pub(super) const LADDER_RULE_TYPES: [(&str, bool); 4] = [
    ("When incident on-call policy is executed", true),
    ("When incident episode on-call policy is executed", true),
    ("When alert on-call policy is executed", false),
    ("When alert episode on-call policy is executed", false),
];

/// A kind of notification method: the channel a ladder names it by, its table, the column a
/// rule names it in, whether it is verified before it is used, and whether it is a person's
/// own - a custom channel is the server's, one any rule may name while it is on.
pub(super) struct MethodTable {
    pub(super) channel: &'static str,
    pub(super) table: &'static str,
    pub(super) column: &'static str,
    pub(super) verified: bool,
    pub(super) personal: bool,
}

impl MethodTable {
    /// The methods of this kind that a step of person `$2`'s ladder in project `$1` may name:
    /// those they may be paged on, honoring `GlobalConfig.allowUnverifiedAdminPhoneNotifications`
    /// for SMS/Call (`#12627`, `#16605`). Of the custom channels, those that are on, which none is
    /// without `custom_channels_active`, and those that their rules name already: a channel that
    /// is turned off sends nothing and leaves nobody's rules (`#20730`).
    pub(super) fn usable(
        &self,
        allow_unverified_admin_phone: bool,
        custom_channels_active: bool,
    ) -> String {
        if !self.personal {
            let is_on = if custom_channels_active {
                r#"m."isEnabled""#
            } else {
                "FALSE"
            };
            return format!(
                r#"SELECT '{}' AS channel, m."_id"::text AS id FROM "{}" m
                   WHERE m."deletedAt" IS NULL AND ({is_on} OR EXISTS (
                       SELECT 1 FROM "UserNotificationRule" r
                       WHERE r."projectId" = $1 AND r."userId" = $2 AND r."deletedAt" IS NULL
                         AND r."{}" = m."_id"))"#,
                self.channel, self.table, self.column
            );
        }
        let verified = if !self.verified {
            ""
        } else if allow_unverified_admin_phone && matches!(self.channel, "SMS" | "Call") {
            r#" AND (m."isVerified" OR COALESCE(m."isAddedByAdmin", FALSE))"#
        } else {
            r#" AND m."isVerified""#
        };
        format!(
            r#"SELECT '{}' AS channel, m."_id"::text AS id FROM "{}" m WHERE m."projectId" = $1
               AND m."userId" = $2 AND m."deletedAt" IS NULL{verified}"#,
            self.channel, self.table
        )
    }
}

pub(super) const METHOD_TABLES: [MethodTable; 11] = [
    MethodTable {
        channel: "Email",
        table: "UserEmail",
        column: "userEmailId",
        verified: true,
        personal: true,
    },
    MethodTable {
        channel: "SMS",
        table: "UserSMS",
        column: "userSmsId",
        verified: true,
        personal: true,
    },
    MethodTable {
        channel: "Call",
        table: "UserCall",
        column: "userCallId",
        verified: true,
        personal: true,
    },
    MethodTable {
        channel: "Push",
        table: "UserPush",
        column: "userPushId",
        verified: true,
        personal: true,
    },
    MethodTable {
        channel: "WhatsApp",
        table: "UserWhatsApp",
        column: "userWhatsAppId",
        verified: true,
        personal: true,
    },
    MethodTable {
        channel: "Telegram",
        table: "UserTelegram",
        column: "userTelegramId",
        verified: true,
        personal: true,
    },
    MethodTable {
        channel: "Slack",
        table: "UserSlack",
        column: "userSlackId",
        verified: true,
        personal: true,
    },
    MethodTable {
        channel: "Microsoft Teams",
        table: "UserMicrosoftTeams",
        column: "userMicrosoftTeamsId",
        verified: true,
        personal: true,
    },
    MethodTable {
        channel: "Mattermost",
        table: "UserMattermost",
        column: "userMattermostId",
        verified: true,
        personal: true,
    },
    MethodTable {
        channel: "Webhook",
        table: "UserWebhook",
        column: "userWebhookId",
        verified: false,
        personal: true,
    },
    MethodTable {
        channel: "Custom Channel",
        table: "CustomNotificationChannel",
        column: "customNotificationChannelId",
        verified: false,
        personal: false,
    },
];

/// The method table of a ladder step's channel, as `OnCallPageChannel` spells it, or without
/// its space (`MicrosoftTeams`).
pub(super) fn method_table(channel: &str) -> Option<&'static MethodTable> {
    let wanted: String = channel.chars().filter(|c| !c.is_whitespace()).collect();
    METHOD_TABLES.iter().find(|t| {
        t.channel
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .eq_ignore_ascii_case(&wanted)
    })
}

/// Node's words for what a run was started for (`UserNotificationEventType`).
pub(super) fn event_type_of(kind: TriggeredRecordKind) -> &'static str {
    match kind {
        TriggeredRecordKind::Incident => "Incident Created",
        TriggeredRecordKind::Alert => "Alert Created",
        TriggeredRecordKind::IncidentEpisode => "Incident Episode Created",
        TriggeredRecordKind::AlertEpisode => "Alert Episode Created",
        TriggeredRecordKind::TestPage => "Test Page",
    }
}

/// The column of a run, or of one of its rows, that names the record it was started for.
pub(super) fn triggered_by_column(kind: TriggeredRecordKind) -> Option<&'static str> {
    match kind {
        TriggeredRecordKind::Incident => Some("triggeredByIncidentId"),
        TriggeredRecordKind::Alert => Some("triggeredByAlertId"),
        TriggeredRecordKind::IncidentEpisode => Some("triggeredByIncidentEpisodeId"),
        TriggeredRecordKind::AlertEpisode => Some("triggeredByAlertEpisodeId"),
        TriggeredRecordKind::TestPage => None,
    }
}

/// The record a row of a run names, and its kind, as a JSON pair read from the row `alias`.
pub(super) fn triggered_by_json(alias: &str) -> String {
    format!(
        r#"CASE WHEN {a}."triggeredByIncidentId" IS NOT NULL THEN jsonb_build_array('incident', {a}."triggeredByIncidentId")
               WHEN {a}."triggeredByAlertId" IS NOT NULL THEN jsonb_build_array('alert', {a}."triggeredByAlertId")
               WHEN {a}."triggeredByIncidentEpisodeId" IS NOT NULL THEN jsonb_build_array('incidentEpisode', {a}."triggeredByIncidentEpisodeId")
               WHEN {a}."triggeredByAlertEpisodeId" IS NOT NULL THEN jsonb_build_array('alertEpisode', {a}."triggeredByAlertEpisodeId")
               ELSE jsonb_build_array('testPage', {a}."onCallDutyPolicyExecutionLogId") END"#,
        a = alias
    )
}

/// A status as Node words it: the name it is serialized as.
pub(super) fn status_text<T: serde::Serialize>(status: T) -> Result<String, DomainError> {
    decode(serde_json::to_value(status).map_err(super::undecodable)?)
}

/// In-process tracker of recent setup reminders keyed by `(project_id, user_id)`.
pub(super) type SetupReminderMap = Arc<RwLock<HashMap<(Uuid, Uuid), DateTime<Utc>>>>;

/// [`OnCallStore`] over Node's tables, through `pool`. A holiday calendar's link is kept
/// encrypted, as Node keeps it: with `encryption_secret`, read with the previous secret too
/// while it is being rotated.
#[derive(Clone)]

pub struct PgOnCallStore {
    pool: PgPool,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
    setup_reminders: SetupReminderMap,
    paging_feed: Option<PagingFeed>,
    enterprise_features: Arc<dyn EnterpriseFeatures>,
    milestones: Arc<ProjectMilestones>,
    mutation_epoch: Arc<AtomicU64>,
    #[cfg(any(test, feature = "testing"))]
    read_query_count: Arc<AtomicU64>,
}

/// The secrets are not printed.
impl std::fmt::Debug for PgOnCallStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgOnCallStore").finish_non_exhaustive()
    }
}

impl PgOnCallStore {
    /// Constructs a production store over `pool`'s database requiring the server's shared
    /// [`ProjectMilestones`] recorder so omitting milestones does not compile (`#21824`).
    pub fn for_server(
        pool: PgPool,
        encryption_secret: impl Into<String>,
        previous_encryption_secret: Option<String>,
        milestones: Arc<ProjectMilestones>,
    ) -> Self {
        Self {
            pool,
            encryption_secret: encryption_secret.into(),
            previous_encryption_secret: previous_encryption_secret.filter(|s| !s.is_empty()),
            setup_reminders: Arc::new(RwLock::new(HashMap::new())),
            paging_feed: None,
            enterprise_features: Arc::new(CommunityEditionFeatures),
            milestones,
            mutation_epoch: Arc::new(AtomicU64::new(0)),
            #[cfg(any(test, feature = "testing"))]
            read_query_count: Arc::new(AtomicU64::new(0)),
        }
    }

    pub(super) fn bump_epoch(&self) {
        self.mutation_epoch.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn count_read_query(&self) {
        #[cfg(any(test, feature = "testing"))]
        self.read_query_count.fetch_add(1, Ordering::Relaxed);
    }

    /// Number of SQL read queries executed through this store handle (for N+1 regression tests).
    #[cfg(any(test, feature = "testing"))]
    pub fn read_query_count(&self) -> u64 {
        self.read_query_count.load(Ordering::Relaxed)
    }

    /// Resets the SQL read query counter to zero.
    #[cfg(any(test, feature = "testing"))]
    pub fn reset_read_query_count(&self) {
        self.read_query_count.store(0, Ordering::Relaxed);
    }

    /// Test-only constructor with default analytics-free [`ProjectMilestones`]. Production code
    /// must call [`Self::for_server`].
    #[cfg(any(test, feature = "testing"))]
    pub fn new(
        pool: PgPool,
        encryption_secret: impl Into<String>,
        previous_encryption_secret: Option<String>,
    ) -> Self {
        let milestones = Arc::new(ProjectMilestones::new(
            pool.clone(),
            AccessChangeRelay::new(),
            None,
        ));
        Self::for_server(
            pool,
            encryption_secret,
            previous_encryption_secret,
            milestones,
        )
    }

    /// Overrides the [`ProjectMilestones`] recorder in tests (`#14805`).
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn with_milestones(mut self, milestones: Arc<ProjectMilestones>) -> Self {
        self.milestones = milestones;
        self
    }

    /// Returns the shared [`ProjectMilestones`] recorder wired into this store.
    pub(crate) fn milestones(&self) -> Arc<ProjectMilestones> {
        Arc::clone(&self.milestones)
    }

    /// The same store, asking `features` whether custom channels are active before readiness
    /// counts one (Node's `CustomNotificationChannelService.getChannelsThatAreOn`, which read
    /// none while they are not). Without it, the Community Edition's answer: none is counted.
    #[must_use]
    pub fn with_enterprise_features(mut self, features: Arc<dyn EnterpriseFeatures>) -> Self {
        self.enterprise_features = features;
        self
    }

    /// The same store, telling `feed` of each step of a run and each notification of a page
    /// it writes, as the tables' hooks tell of a write through the records' service: the
    /// record's feed, the step's channel list and the run's chat message
    /// ([`crate::paging_feed`]).
    #[must_use]
    pub fn with_paging_feed(mut self, feed: PagingFeed) -> Self {
        self.paging_feed = Some(feed);
        self
    }

    pub(super) async fn begin(&self) -> Result<Transaction<'static, Postgres>, DomainError> {
        self.pool.begin().await.map_err(failed)
    }

    pub(super) async fn all(&self, sql: &str, id: Uuid) -> Result<Vec<Value>, DomainError> {
        self.count_read_query();
        sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)
    }

    pub(super) async fn one(&self, sql: &str, id: Uuid) -> Result<Option<Value>, DomainError> {
        self.count_read_query();
        sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)
    }

    pub(super) async fn policies(
        &self,
        filter: &str,
        id: Uuid,
    ) -> Result<Vec<OnCallPolicyRecord>, DomainError> {
        let sql = format!(
            r#"SELECT jsonb_build_object('id', p."_id", 'projectId', p."projectId", 'name', p."name",
                   'repeatPolicyIfNoOneAcknowledges', p."repeatPolicyIfNoOneAcknowledges",
                   'repeatPolicyIfNoOneAcknowledgesNoOfTimes',
                       GREATEST(p."repeatPolicyIfNoOneAcknowledgesNoOfTimes", 0),
                   'ownerTeamIds', COALESCE((SELECT jsonb_agg(o."teamId" ORDER BY o."createdAt", o."_id")
                       FROM "OnCallDutyPolicyOwnerTeam" o WHERE o."onCallDutyPolicyId" = p."_id"
                       AND o."projectId" = p."projectId" AND o."deletedAt" IS NULL), '[]'::jsonb))
               FROM "OnCallDutyPolicy" p WHERE {filter} AND p."deletedAt" IS NULL
               ORDER BY p."name", p."_id""#
        );
        decode_all(self.all(&sql, id).await?)
    }

    pub(super) async fn schedules(
        &self,
        filter: &str,
        id: Uuid,
    ) -> Result<Vec<OnCallScheduleRecord>, DomainError> {
        self.schedules_on(&self.pool, filter, id).await
    }

    /// [`Self::schedules`], read on `connection`: whoever holds one asks for no second, which
    /// those who hold the others may be waiting for too.
    pub(super) async fn schedules_on(
        &self,
        connection: impl PgExecutor<'_>,
        filter: &str,
        id: Uuid,
    ) -> Result<Vec<OnCallScheduleRecord>, DomainError> {
        let sql = format!(
            r#"SELECT jsonb_build_object('id', s."_id", 'projectId', s."projectId", 'name', s."name",
                   'timezone', s."timezone", 'coversOnlyActiveHours', s."coversOnlyActiveHours",
                   'rosterOffHoursUntil', s."rosterOffHoursUntil",
                   'currentUserIdOnRoster', s."currentUserIdOnRoster",
                   'nextUserIdOnRoster', s."nextUserIdOnRoster",
                   'shiftConfigVersion', COALESCE(s."shiftConfigVersion", 0),
                   'ownerTeamIds', COALESCE((SELECT jsonb_agg(o."teamId" ORDER BY o."createdAt", o."_id")
                       FROM "OnCallDutyPolicyScheduleOwnerTeam" o
                       WHERE o."onCallDutyPolicyScheduleId" = s."_id"
                       AND o."projectId" = s."projectId" AND o."deletedAt" IS NULL), '[]'::jsonb),
                   'ownerUserIds', COALESCE((SELECT jsonb_agg(u."userId" ORDER BY u."createdAt", u."_id")
                       FROM "OnCallDutyPolicyScheduleOwnerUser" u
                       WHERE u."onCallDutyPolicyScheduleId" = s."_id"
                       AND u."projectId" = s."projectId" AND u."deletedAt" IS NULL), '[]'::jsonb),
                   'labelIds', COALESCE((SELECT jsonb_agg(l."labelId" ORDER BY l."labelId")
                       FROM "OnCallDutyPolicyScheduleLabel" l
                       WHERE l."onCallDutyPolicyScheduleId" = s."_id"), '[]'::jsonb),
                   'layers', COALESCE((SELECT jsonb_agg(jsonb_build_object('id', l."_id",
                       'name', l."name", 'order', l."order", 'startsAt', l."startsAt",
                       'handOffTime', l."handOffTime", 'rotation', l."rotation",
                       'restrictionTimes', l."restrictionTimes",
                       'holidayCalendarId', l."holidayCalendarId",
                       'users', COALESCE((SELECT jsonb_agg(jsonb_build_object('id', u."_id",
                           'userId', u."userId", 'order', u."order") ORDER BY u."order", u."_id")
                           FROM "OnCallDutyPolicyScheduleLayerUser" u
                           WHERE u."onCallDutyPolicyScheduleLayerId" = l."_id"
                           AND u."deletedAt" IS NULL), '[]'::jsonb))
                       ORDER BY l."order", l."_id")
                       FROM "OnCallDutyPolicyScheduleLayer" l
                       WHERE l."onCallDutyPolicyScheduleId" = s."_id" AND l."deletedAt" IS NULL), '[]'::jsonb))
               FROM "OnCallDutyPolicySchedule" s WHERE {filter} AND s."deletedAt" IS NULL
               ORDER BY s."name", s."_id""#
        );
        self.count_read_query();
        let rows = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_all(connection)
            .await
            .map_err(failed)?;
        let rows: Vec<ScheduleRow> = decode_readable(rows, "on-call schedule");
        rows.into_iter().map(ScheduleRow::into_record).collect()
    }

    /// The user overrides that `filter` finds for `id`, the first to start first. Each says
    /// whether its cover is no member of the project: only invited, or gone. Whoever has left since
    /// an override ended did cover it, and stays its cover.
    pub(super) async fn overrides(
        &self,
        filter: &str,
        id: Uuid,
    ) -> Result<Vec<StoredUserOverride>, DomainError> {
        let sql = format!(
            r#"SELECT jsonb_build_object('id', o."_id", 'projectId', o."projectId",
                   'overrideUserId', o."overrideUserId", 'routeAlertsToUserId', o."routeAlertsToUserId",
                   'onCallDutyPolicyId', o."onCallDutyPolicyId",
                   'onCallDutyPolicyScheduleId', o."onCallDutyPolicyScheduleId",
                   'startsAt', o."startsAt", 'endsAt', o."endsAt",
                   'coverIsNoMember', COALESCE(
                       (SELECT NOT bool_or(COALESCE(m."hasAcceptedInvitation", FALSE))
                        FROM "TeamMember" m
                        WHERE m."projectId" = o."projectId" AND m."userId" = o."routeAlertsToUserId"
                        AND m."deletedAt" IS NULL),
                       o."routeAlertsToUserId" IS NOT NULL AND o."endsAt" > now()))
               FROM "OnCallDutyPolicyUserOverride" o WHERE {filter} AND o."deletedAt" IS NULL
               ORDER BY o."startsAt", o."createdAt", o."_id""#
        );
        let rows: Vec<OverrideRow> = decode_readable(self.all(&sql, id).await?, "user override");
        Ok(rows
            .into_iter()
            .map(|row| StoredUserOverride {
                id: row.id,
                project_id: row.project_id,
                record: UserOverrideRecord {
                    override_user_id: row.override_user_id,
                    route_alerts_to_user_id: row.route_alerts_to_user_id,
                    on_call_duty_policy_id: row.on_call_duty_policy_id,
                    on_call_duty_policy_schedule_id: row.on_call_duty_policy_schedule_id,
                    starts_at: row.starts_at,
                    ends_at: row.ends_at,
                    cover_is_no_member: row.cover_is_no_member,
                },
            })
            .collect())
    }

    pub(super) async fn teams(
        &self,
        filter: &str,
        id: Uuid,
    ) -> Result<Vec<TeamRecord>, DomainError> {
        let sql = format!(
            r#"SELECT jsonb_build_object('id', t."_id", 'projectId', t."projectId", 'name', t."name",
                   'createdAt', t."createdAt",
                   'memberUserIds', COALESCE((SELECT jsonb_agg(DISTINCT m."userId")
                       FROM "TeamMember" m WHERE m."teamId" = t."_id" AND m."deletedAt" IS NULL
                       AND m."hasAcceptedInvitation" AND m."userId" IS NOT NULL), '[]'::jsonb))
               FROM "Team" t WHERE {filter} AND t."deletedAt" IS NULL
               ORDER BY t."createdAt", t.xmin::text::bigint, t."_id""#
        );
        Ok(decode_readable(self.all(&sql, id).await?, "team"))
    }

    pub(super) async fn execution_logs(
        &self,
        filter: &str,
        id: Uuid,
    ) -> Result<Vec<ExecutionLogRecord>, DomainError> {
        let sql = format!("{EXECUTION_LOG_SELECT} WHERE {filter} AND e.\"deletedAt\" IS NULL ORDER BY e.\"createdAt\" DESC, e.\"_id\"");
        let rows: Vec<ExecutionLogRow> = decode_all(self.all(&sql, id).await?)?;
        rows.into_iter().map(ExecutionLogRow::into_record).collect()
    }

    /// The pages `filter` finds, its `$1` and `$2` bound to `ids`, the first written first.
    pub(super) async fn user_logs(
        &self,
        filter: &str,
        ids: &[Uuid],
    ) -> Result<Vec<UserOnCallLogRecord>, DomainError> {
        let sql = format!(
            r#"SELECT jsonb_build_object('id', u."_id", 'projectId', u."projectId",
                   'userId', u."userId", 'executionLogId', u."onCallDutyPolicyExecutionLogId",
                   'escalationRuleId', u."onCallDutyPolicyEscalationRuleId",
                   'triggeredBy', {triggered}, 'status', u."status",
                   'statusMessage', u."statusMessage",
                   'mergedIntoUserOnCallLogId', u."mergedIntoUserOnCallLogId",
                   'acknowledgedAt', u."acknowledgedAt", 'createdAt', u."createdAt",
                   'updatedAt', u."updatedAt",
                   'isObserverPage', COALESCE(e."isObserverPage", FALSE))
               FROM "UserOnCallLog" u
               LEFT JOIN "OnCallDutyPolicyExecutionLog" e
                 ON e."_id" = u."onCallDutyPolicyExecutionLogId"
               WHERE {filter} AND u."deletedAt" IS NULL
               ORDER BY u."createdAt", u.xmin::text::bigint, u."_id""#,
            triggered = triggered_by_json("u"),
        );
        let query = ids.iter().fold(
            sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(sql.as_str())),
            |query, id| query.bind(id),
        );
        let rows: Vec<UserLogRow> = decode_all(query.fetch_all(&self.pool).await.map_err(failed)?)?;
        rows.into_iter().map(UserLogRow::into_record).collect()
    }

    pub(super) async fn user_log_timelines(
        &self,
        filter: &str,
        id: Uuid,
    ) -> Result<Vec<UserOnCallLogTimelineRecord>, DomainError> {
        let sql = format!(
            r#"SELECT jsonb_build_object('id', t."_id", 'projectId', t."projectId",
                   'userId', t."userId", 'executionLogId', t."onCallDutyPolicyExecutionLogId",
                   'userOnCallLogId', t."userNotificationLogId",
                   'channel', CASE WHEN t."userCallId" IS NOT NULL THEN 'Call'
                       WHEN t."userSmsId" IS NOT NULL THEN 'SMS'
                       WHEN t."userEmailId" IS NOT NULL THEN 'Email'
                       WHEN t."userWhatsAppId" IS NOT NULL THEN 'WhatsApp'
                       WHEN t."userTelegramId" IS NOT NULL THEN 'Telegram'
                       WHEN t."userSlackId" IS NOT NULL THEN 'Slack'
                       WHEN t."userMicrosoftTeamsId" IS NOT NULL THEN 'MicrosoftTeams'
                       WHEN t."userMattermostId" IS NOT NULL THEN 'Mattermost'
                       WHEN t."userWebhookId" IS NOT NULL THEN 'Webhook'
                       WHEN t."customNotificationChannelId" IS NOT NULL THEN 'Custom Channel'
                       ELSE 'Push' END,
                   'status', t."status", 'statusMessage', t."statusMessage",
                   'isObserver', COALESCE((SELECT e."isObserverPage" FROM "OnCallDutyPolicyExecutionLog" e
                       WHERE e."_id" = t."onCallDutyPolicyExecutionLogId"), false),
                   'acknowledgedAt', t."acknowledgedAt", 'createdAt', t."createdAt")
               FROM "UserOnCallLogTimeline" t WHERE {filter} AND t."deletedAt" IS NULL
               ORDER BY t."createdAt", t.xmin::text::bigint, t."_id""#
        );
        decode_all(self.all(&sql, id).await?)
    }
}

#[async_trait]
impl OnCallStore for PgOnCallStore {
    async fn get_policy(&self, policy_id: &str) -> Result<Option<OnCallPolicyRecord>, DomainError> {
        self.get_policy_impl(policy_id).await
    }

    async fn list_policies(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallPolicyRecord>, DomainError> {
        self.list_policies_impl(project_id).await
    }

    async fn list_policies_in_service(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallPolicyRecord>, DomainError> {
        self.list_policies_in_service_impl(project_id).await
    }

    async fn upsert_policy(&self, policy: OnCallPolicyRecord) -> Result<(), DomainError> {
        self.upsert_policy_impl(policy).await
    }

    async fn list_escalation_rules(
        &self,
        policy_id: &str,
    ) -> Result<Vec<EscalationRuleRecord>, DomainError> {
        self.list_escalation_rules_impl(policy_id).await
    }

    async fn list_project_escalation_rules(
        &self,
        project_id: &str,
    ) -> Result<Vec<EscalationRuleRecord>, DomainError> {
        self.list_project_escalation_rules_impl(project_id).await
    }

    fn mutation_epoch(&self) -> u64 {
        self.mutation_epoch.load(Ordering::Relaxed)
    }

    async fn upsert_escalation_rule(&self, rule: EscalationRuleRecord) -> Result<(), DomainError> {
        self.upsert_escalation_rule_impl(rule).await
    }

    async fn delete_escalation_rule(
        &self,
        policy_id: &str,
        rule_id: &str,
    ) -> Result<bool, DomainError> {
        self.delete_escalation_rule_impl(policy_id, rule_id).await
    }

    async fn get_schedule(
        &self,
        schedule_id: &str,
    ) -> Result<Option<OnCallScheduleRecord>, DomainError> {
        self.get_schedule_impl(schedule_id).await
    }

    async fn list_schedules(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallScheduleRecord>, DomainError> {
        self.list_schedules_impl(project_id).await
    }

    async fn upsert_schedule(&self, schedule: OnCallScheduleRecord) -> Result<(), DomainError> {
        self.upsert_schedule_impl(schedule).await
    }

    async fn compare_and_save_schedule_layers(
        &self,
        schedule_id: &str,
        expected_version: &str,
        new_layers: Vec<StoredScheduleLayer>,
    ) -> Result<ScheduleLayersState, DomainError> {
        self.compare_and_save_schedule_layers_impl(schedule_id, expected_version, new_layers)
            .await
    }

    async fn refresh_schedule_roster_and_bump_version(
        &self,
        schedule_id: &str,
        current_user_id: Option<String>,
        next_user_id: Option<String>,
        roster_start_at: Option<DateTime<Utc>>,
        roster_handoff_at: Option<DateTime<Utc>>,
        roster_off_hours_until: Option<DateTime<Utc>>,
    ) -> Result<(), DomainError> {
        self.refresh_schedule_roster_and_bump_version_impl(
            schedule_id,
            current_user_id,
            next_user_id,
            roster_start_at,
            roster_handoff_at,
            roster_off_hours_until,
        )
        .await
    }

    async fn find_project_member_ids(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<HashSet<String>, DomainError> {
        self.find_project_member_ids_impl(project_id, user_ids)
            .await
    }

    async fn policies_paging_schedules(
        &self,
        _project_id: &str,
        schedule_ids: &[String],
    ) -> Result<HashMap<String, Vec<PagingPolicy>>, DomainError> {
        self.policies_paging_schedules_impl(schedule_ids).await
    }

    async fn list_overrides(
        &self,
        project_id: &str,
    ) -> Result<Vec<StoredUserOverride>, DomainError> {
        self.list_overrides_impl(project_id).await
    }

    async fn get_override(
        &self,
        override_id: &str,
    ) -> Result<Option<StoredUserOverride>, DomainError> {
        self.get_override_impl(override_id).await
    }

    async fn upsert_override(&self, ov: StoredUserOverride) -> Result<(), DomainError> {
        self.upsert_override_impl(ov).await
    }

    async fn list_time_logs(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallTimeLogRecord>, DomainError> {
        self.list_time_logs_impl(project_id).await
    }

    async fn upsert_time_log(&self, log: OnCallTimeLogRecord) -> Result<(), DomainError> {
        self.upsert_time_log_impl(log).await
    }

    async fn get_team(&self, team_id: &str) -> Result<Option<TeamRecord>, DomainError> {
        self.get_team_impl(team_id).await
    }

    async fn list_teams(&self, project_id: &str) -> Result<Vec<TeamRecord>, DomainError> {
        self.list_teams_impl(project_id).await
    }

    async fn upsert_team(&self, team: TeamRecord) -> Result<(), DomainError> {
        self.upsert_team_impl(team).await
    }

    async fn get_user_readiness(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Option<UserReadinessProfile>, DomainError> {
        self.get_user_readiness_impl(project_id, user_id).await
    }

    async fn list_user_readiness(
        &self,
        project_id: &str,
    ) -> Result<Vec<UserReadinessProfile>, DomainError> {
        self.list_user_readiness_impl(project_id).await
    }

    async fn readiness_facts(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<Vec<ReadinessFacts>, DomainError> {
        self.readiness_facts_impl(project_id, user_ids).await
    }

    async fn get_project_readiness_settings(
        &self,
        project_id: &str,
    ) -> Result<ProjectReadinessSettings, DomainError> {
        self.get_project_readiness_settings_impl(project_id).await
    }

    async fn list_user_paging_rules_for_severity(
        &self,
        project_id: &str,
        user_id: &str,
        kind: TestedKind,
        severity_id: Option<&str>,
    ) -> Result<TestPageUserPagingRules, DomainError> {
        self.list_user_paging_rules_for_severity_impl(project_id, user_id, kind, severity_id)
            .await
    }

    async fn upsert_user_readiness(
        &self,
        profile: UserReadinessProfile,
    ) -> Result<(), DomainError> {
        self.upsert_user_readiness_impl(profile).await
    }

    async fn get_default_paging_ladder(
        &self,
        project_id: &str,
    ) -> Result<Vec<PagingLadderStep>, DomainError> {
        let steps = self.get_default_paging_ladder_steps(project_id).await?;
        Ok(steps.iter().map(PagingLadderSaveStep::to_plain).collect())
    }

    async fn get_default_paging_ladder_steps(
        &self,
        project_id: &str,
    ) -> Result<Vec<PagingLadderSaveStep>, DomainError> {
        self.get_default_paging_ladder_steps_impl(project_id).await
    }

    async fn set_default_paging_ladder(
        &self,
        project_id: &str,
        steps: Vec<PagingLadderStep>,
    ) -> Result<(), DomainError> {
        self.set_default_paging_ladder_impl(project_id, steps).await
    }

    async fn get_user_paging_ladder(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Vec<PagingLadderStep>, DomainError> {
        let steps = self
            .get_user_paging_ladder_steps(project_id, user_id)
            .await?;
        Ok(steps.iter().map(PagingLadderSaveStep::to_plain).collect())
    }

    async fn get_user_paging_ladder_steps(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Vec<PagingLadderSaveStep>, DomainError> {
        self.get_user_paging_ladder_steps_impl(project_id, user_id)
            .await
    }

    async fn set_user_paging_ladder(
        &self,
        project_id: &str,
        user_id: &str,
        steps: Vec<PagingLadderStep>,
    ) -> Result<(), DomainError> {
        self.set_user_paging_ladder_impl(project_id, user_id, steps)
            .await
    }

    async fn apply_user_paging_ladder(
        &self,
        project_id: &str,
        user_id: &str,
        steps: &[PagingLadderSaveStep],
        keep_cards: &[PagingLadderKeepCard],
    ) -> Result<PagingLadderSaveResult, DomainError> {
        self.apply_user_paging_ladder_impl(project_id, user_id, steps, keep_cards)
            .await
    }

    async fn upsert_on_call_rule(&self, rule: OnCallRuleRecord) -> Result<(), DomainError> {
        self.upsert_on_call_rule_impl(rule).await
    }

    async fn list_on_call_rules(
        &self,
        project_id: &str,
        kind: OnCallRuleKind,
    ) -> Result<Vec<OnCallRuleRecord>, DomainError> {
        self.list_on_call_rules_impl(project_id, kind).await
    }

    async fn get_holiday_calendar(
        &self,
        calendar_id: &str,
    ) -> Result<Option<HolidayCalendarRecord>, DomainError> {
        self.get_holiday_calendar_impl(calendar_id).await
    }

    async fn list_holiday_calendars_by_ids(
        &self,
        calendar_ids: &[String],
    ) -> Result<Vec<HolidayCalendarRecord>, DomainError> {
        self.list_holiday_calendars_by_ids_impl(calendar_ids).await
    }

    async fn upsert_holiday_calendar(
        &self,
        calendar: HolidayCalendarRecord,
    ) -> Result<(), DomainError> {
        self.upsert_holiday_calendar_impl(calendar).await
    }

    async fn claim_holiday_calendar(
        &self,
        calendar_id: &str,
        at: DateTime<Utc>,
    ) -> Result<Option<HolidayCalendarRecord>, DomainError> {
        self.claim_holiday_calendar_impl(calendar_id, at).await
    }

    async fn keep_holiday_calendar_read(
        &self,
        calendar: &HolidayCalendarRecord,
        read: HolidayCalendarRead,
    ) -> Result<bool, DomainError> {
        self.keep_holiday_calendar_read_impl(calendar, &read).await
    }

    async fn get_last_fire_drill(
        &self,
        project_id: &str,
        monitor_id: &str,
    ) -> Result<Option<FireDrillRecord>, DomainError> {
        self.get_last_fire_drill_impl(project_id, monitor_id).await
    }

    async fn add_fire_drill(&self, drill: FireDrillRecord) -> Result<(), DomainError> {
        self.add_fire_drill_impl(drill).await
    }

    async fn get_execution_log(
        &self,
        execution_log_id: &str,
    ) -> Result<Option<ExecutionLogRecord>, DomainError> {
        self.get_execution_log_impl(execution_log_id).await
    }

    async fn upsert_execution_log(&self, log: ExecutionLogRecord) -> Result<(), DomainError> {
        self.upsert_execution_log_impl(log, None).await
    }

    async fn start_direct_page_run(
        &self,
        run: ExecutionLogRecord,
        message: Option<&str>,
    ) -> Result<(), DomainError> {
        self.upsert_execution_log_impl(run, message).await
    }

    async fn tell_run_feed(&self, run_id: &str, news: RunFeedNews) {
        self.tell_run_feed_impl(run_id, news).await
    }

    async fn recover_pending_initial_feed_entry(
        &self,
        run_id: &str,
        pending: &crate::policy_runs::in_flight::StartedFeedPending,
    ) {
        self.recover_pending_initial_feed_entry_impl(run_id, pending)
            .await
    }

    async fn recover_started_feed_entry_for_escalation(&self, run_id: &str) {
        self.recover_started_feed_entry_for_escalation_impl(run_id)
            .await
    }

    async fn claim_waiting_execution(
        &self,
        execution_log_id: &str,
        now: DateTime<Utc>,
        status_message: &str,
    ) -> Result<bool, DomainError> {
        self.claim_waiting_execution_impl(execution_log_id, now, status_message)
            .await
    }

    async fn claim_escalation_advance(
        &self,
        execution_log_id: &str,
        expected_last_executed_at: Option<DateTime<Utc>>,
        new_last_executed_at: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        self.claim_escalation_advance_impl(
            execution_log_id,
            expected_last_executed_at,
            new_last_executed_at,
        )
        .await
    }

    async fn give_back_escalation_advance(
        &self,
        execution_log_id: &str,
        claimed_at: DateTime<Utc>,
        previous_last_executed_at: Option<DateTime<Utc>>,
    ) -> Result<bool, DomainError> {
        self.give_back_escalation_advance_impl(
            execution_log_id,
            claimed_at,
            previous_last_executed_at,
        )
        .await
    }

    async fn write_run_progress(
        &self,
        log: &ExecutionLogRecord,
        from: &RunPlace,
    ) -> Result<bool, DomainError> {
        self.write_run_progress_impl(log, from).await
    }

    async fn correct_answered_run(
        &self,
        log: &ExecutionLogRecord,
        user_id: &str,
    ) -> Result<(), DomainError> {
        self.correct_answered_run_impl(log, user_id).await
    }

    async fn add_execution_log_timeline(
        &self,
        row: ExecutionLogTimelineRecord,
    ) -> Result<(), DomainError> {
        self.add_execution_log_timeline_impl(row).await
    }

    async fn set_execution_log_timeline_status(
        &self,
        id: &str,
        status: &str,
        status_message: &str,
    ) -> Result<(), DomainError> {
        self.set_execution_log_timeline_status_impl(id, status, status_message)
            .await
    }

    async fn answer_line_of_page(
        &self,
        user_on_call_log_id: &str,
        status_message: &str,
        answered_at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        self.answer_line_of_page_impl(user_on_call_log_id, status_message, answered_at)
            .await
    }

    async fn list_execution_log_timelines(
        &self,
        execution_log_id: &str,
    ) -> Result<Vec<ExecutionLogTimelineRecord>, DomainError> {
        self.list_execution_log_timelines_impl(execution_log_id)
            .await
    }

    async fn get_user_on_call_log(
        &self,
        id: &str,
    ) -> Result<Option<UserOnCallLogRecord>, DomainError> {
        self.get_user_on_call_log_impl(id).await
    }

    async fn list_pages_of_run(
        &self,
        execution_log_id: &str,
    ) -> Result<Vec<UserOnCallLogRecord>, DomainError> {
        self.list_pages_of_run_impl(execution_log_id).await
    }

    async fn list_pages_of_person(
        &self,
        run: &ExecutionLogRecord,
        user_id: &str,
    ) -> Result<Vec<UserOnCallLogRecord>, DomainError> {
        self.list_pages_of_person_impl(run, user_id).await
    }

    async fn list_pages_of_person_about(
        &self,
        project_id: &str,
        record_kind: TriggeredRecordKind,
        record_id: &str,
        user_id: &str,
    ) -> Result<Vec<UserOnCallLogRecord>, DomainError> {
        self.list_pages_of_person_about_impl(project_id, record_kind, record_id, user_id)
            .await
    }

    async fn upsert_user_on_call_log(&self, log: UserOnCallLogRecord) -> Result<(), DomainError> {
        self.upsert_user_on_call_log_impl(log).await
    }

    async fn get_user_on_call_log_timeline(
        &self,
        id: &str,
    ) -> Result<Option<UserOnCallLogTimelineRecord>, DomainError> {
        self.get_user_on_call_log_timeline_impl(id).await
    }

    async fn list_notifications_of_run(
        &self,
        execution_log_id: &str,
    ) -> Result<Vec<UserOnCallLogTimelineRecord>, DomainError> {
        self.list_notifications_of_run_impl(execution_log_id).await
    }

    async fn list_page_messages(
        &self,
        run: &ExecutionLogRecord,
    ) -> Result<Vec<PageMessage>, DomainError> {
        self.list_page_messages_impl(&run.id).await
    }

    async fn upsert_user_on_call_log_timeline(
        &self,
        row: UserOnCallLogTimelineRecord,
    ) -> Result<(), DomainError> {
        self.upsert_user_on_call_log_timeline_impl(row).await
    }

    async fn claim_user_on_call_log_timeline_acknowledge(
        &self,
        id: &str,
        from_statuses: &[&str],
        acknowledged_at: DateTime<Utc>,
        status_message: &str,
    ) -> Result<bool, DomainError> {
        self.claim_user_on_call_log_timeline_acknowledge_impl(
            id,
            from_statuses,
            acknowledged_at,
            status_message,
        )
        .await
    }

    async fn pass_pages_on(
        &self,
        pages: Vec<UserOnCallLogRecord>,
        from: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        self.pass_pages_on_impl(pages, from, at).await
    }

    async fn resolve_user_display_names(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<HashMap<String, String>, DomainError> {
        self.resolve_user_display_names_impl(project_id, user_ids)
            .await
    }

    async fn read_people(
        &self,
        user_ids: &[String],
    ) -> Result<HashMap<String, PersonInWords>, DomainError> {
        self.read_people_impl(user_ids).await
    }

    async fn resolve_user_profiles(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<HashMap<String, UserProfileSummary>, DomainError> {
        self.resolve_user_profiles_impl(project_id, user_ids).await
    }

    async fn find_accepted_project_member_ids(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<Option<HashSet<String>>, DomainError> {
        self.find_accepted_project_member_ids_impl(project_id, user_ids)
            .await
    }

    async fn has_own_telephony(&self, project_id: &str) -> Result<(bool, bool), DomainError> {
        let Some(project) = uuid_of(project_id) else {
            return Ok((false, false));
        };
        let has_own = |is_call: bool| async move {
            let secret = &self.encryption_secret;
            let previous = self.previous_encryption_secret.as_deref();
            let own = own_telephony(&self.pool, project, is_call, secret, previous).await;
            own.map(|own| own.is_some()).map_err(failed)
        };
        Ok((has_own(false).await?, has_own(true).await?))
    }

    fn custom_channels_are_active(&self) -> bool {
        custom_channels_are_active(self.enterprise_features.as_ref())
    }

    async fn refresh_schedule_roster_snapshot(
        &self,
        schedule_id: &str,
        snapshot: &ScheduleRosterSnapshot,
        bump_version: bool,
    ) -> Result<(), DomainError> {
        self.refresh_schedule_roster_snapshot_impl(schedule_id, snapshot, bump_version)
            .await
    }

    fn give_role_of_policy(&self, run: &ExecutionLogRecord, people: &[String]) {
        let paged = PagedByPolicy::of(run, people);
        let Some((feed, paged)) = self.paging_feed.as_ref().zip(paged) else {
            return;
        };
        let service = feed.deps().service.clone();
        on_their_way::after_pages(async move { paged.give_role(&service).await });
    }

    async fn acknowledge_triggered_record(
        &self,
        project_id: &str,
        record_kind: TriggeredRecordKind,
        record_id: &str,
        user_id: &str,
    ) -> Result<bool, DomainError> {
        self.acknowledge_triggered_record_impl(project_id, record_kind, record_id, user_id)
            .await
    }

    async fn read_triggered_record_state(
        &self,
        project_id: &str,
        record_kind: TriggeredRecordKind,
        record_id: &str,
    ) -> Result<RecordLifecycleState, DomainError> {
        self.read_triggered_record_state_impl(project_id, record_kind, record_id)
            .await
    }

    async fn was_triggered_record_taken_since(
        &self,
        project_id: &str,
        record_kind: TriggeredRecordKind,
        record_id: &str,
        since: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        self.was_triggered_record_taken_since_impl(project_id, record_kind, record_id, since)
            .await
    }

    async fn read_acknowledger(
        &self,
        project_id: &str,
        record_kind: TriggeredRecordKind,
        record_id: &str,
    ) -> Result<Option<String>, DomainError> {
        self.read_acknowledger_impl(project_id, record_kind, record_id)
            .await
    }

    async fn start_ack_timeout_on_page_acknowledged(
        &self,
        execution_log_id: &str,
        acknowledged_at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        self.start_ack_timeout_on_page_acknowledged_impl(execution_log_id, acknowledged_at)
            .await
    }

    async fn record_first_paged_at(
        &self,
        record_kind: TriggeredRecordKind,
        record_id: &str,
        at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        self.record_first_paged_at_impl(record_kind, record_id, at)
            .await
    }

    async fn list_user_projects_with_on_call_policies(
        &self,
        user_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        self.list_user_projects_with_on_call_policies_impl(user_id)
            .await
    }
}
