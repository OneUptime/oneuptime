//! [`OnCallStore`] over Node's tables: on-call duty policies, their escalation rules,
//! schedules and their layers, overrides, time logs, teams, paging ladders, holiday
//! calendars, and the runs of a policy (`OnCallDutyPolicyExecutionLog`), their timelines,
//! and each person's page (`UserOnCallLog`) and its notifications (`UserOnCallLogTimeline`).

use super::{
    decode, decode_all, failed, fit, id_to_write, ids_to_write, optional_id, uuid_of, IN_ORDER,
    SYSTEM_ACTOR,
};
use crate::escalation::{
    ExecutionLogRecord, ExecutionLogTimelineRecord, OnCallDutyPolicyStatus, TriggeredRecordKind,
    UserNotificationExecutionStatus, UserOnCallLogRecord, UserOnCallLogTimelineRecord,
};
use crate::paging_feed::{PagingFeed, RunFeedNews};
use crate::readiness::{
    refused_by_recipient, ReadinessFacts, SentPage, Standing, JUDGED_CHANNELS, PAGES_JUDGED,
};
use crate::schedule_math::{
    DailyRestriction, DayOfWeek, HolidayDates, LayerConfig, RestrictionTimes, RestrictionType,
    RotationInterval, RotationUnit, ScheduleLayersSaveUtil, ScheduleLayersState,
    ScheduleRosterSnapshot, UserOverrideRecord, WallClockTime, WeeklyRestriction,
};
use crate::state::{
    schedule_layers_state_of, DomainError, EscalationRuleRecord, FireDrillRecord,
    HolidayCalendarRecord, OnCallPolicyRecord, OnCallRuleKind, OnCallRuleRecord,
    OnCallRuleWhenToPage, OnCallScheduleRecord, OnCallStore, OnCallTimeLogRecord,
    PagingLadderKeepCard, PagingLadderSaveResult, PagingLadderSaveStep, PagingLadderStep,
    ProjectReadinessSettings, ReadinessCoverageCellRecord, ReadinessMethodRecord,
    StoredScheduleLayer, StoredScheduleLayerUser, StoredUserOverride, TeamRecord,
    UserProfileSummary, UserReadinessProfile, SCHEDULE_LAYERS_CONFLICT_MESSAGE,
};
use async_trait::async_trait;
use chrono::{DateTime, Datelike, Duration, NaiveDate, Offset, TimeZone, Timelike, Utc};
use ou_db_pg::enterprise_features::{
    custom_channels_are_active, CommunityEditionFeatures, EnterpriseFeatures,
};
use ou_db_pg::milestones::{
    is_notification_delivered_status, ActivationMilestone, ProjectMilestones,
    ProjectMilestonesRelay,
};
use ou_db_pg::{AccessChangeRelay, Slug};
use ou_tz::Tz;
use parking_lot::RwLock;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{PgPool, Postgres, Row, Transaction};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// The mask token used by Node's `OnCallReadinessService.IDENTIFIER_MASK`.
const IDENTIFIER_MASK: &str = "•••";

/// How many trailing digits of a phone number are revealed by `mask_identifier`.
const REVEALED_PHONE_DIGITS: usize = 4;

/// The row the server's settings are saved in (`ObjectID.getZeroObjectID()`).
const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();

/// How long Node holds a schedule's change before its workers tell it
/// (`ScheduleLayerChanges.QUIET_PERIOD_IN_SECONDS`).
const LAYER_CHANGE_QUIET_SECONDS: i64 = 30;

/// The Monday of the week a layer's restriction times are written in. Node keeps each time
/// of day as a moment read on the schedule's clock (`RestrictionTimes`), and puts each end
/// of a weekly window on the day its moment falls on there, whatever day the window names
/// (`WeeklyWindowDays.readWindowOnClock`): so each end is written on the day it names. No
/// zone's clock changes that week, so a moment is on the clock at the time it was written.
const RESTRICTION_WEEK: (i32, u32, u32) = (2026, 1, 5);

/// The days of the week from Monday, as a moment's weekday counts them.
const DAYS_FROM_MONDAY: [DayOfWeek; 7] = [
    DayOfWeek::Monday,
    DayOfWeek::Tuesday,
    DayOfWeek::Wednesday,
    DayOfWeek::Thursday,
    DayOfWeek::Friday,
    DayOfWeek::Saturday,
    DayOfWeek::Sunday,
];

/// The rule types a paging ladder is written as (`PagingLadderService`'s `LADDER_RULE_TYPES`).
const LADDER_RULE_TYPES: [(&str, bool); 4] = [
    ("When incident on-call policy is executed", true),
    ("When incident episode on-call policy is executed", true),
    ("When alert on-call policy is executed", false),
    ("When alert episode on-call policy is executed", false),
];

/// A kind of notification method: the channel a ladder names it by, its table, the column a
/// rule names it in, whether it is verified before it is used, and whether it is a person's
/// own - a custom channel is the server's, one any rule may name while it is on.
struct MethodTable {
    channel: &'static str,
    table: &'static str,
    column: &'static str,
    verified: bool,
    personal: bool,
}

impl MethodTable {
    /// The methods of this kind `$1`'s person `$2` may be paged on in project `$1`.
    fn usable(&self) -> String {
        if !self.personal {
            return format!(
                r#"SELECT '{}' AS channel, m."_id"::text AS id FROM "{}" m
                   WHERE m."isEnabled" AND m."deletedAt" IS NULL"#,
                self.channel, self.table
            );
        }
        let verified = if self.verified {
            r#" AND m."isVerified""#
        } else {
            ""
        };
        format!(
            r#"SELECT '{}' AS channel, m."_id"::text AS id FROM "{}" m WHERE m."projectId" = $1
               AND m."userId" = $2 AND m."deletedAt" IS NULL{verified}"#,
            self.channel, self.table
        )
    }
}

const METHOD_TABLES: [MethodTable; 11] = [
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
fn method_table(channel: &str) -> Option<&'static MethodTable> {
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
fn event_type_of(kind: TriggeredRecordKind) -> &'static str {
    match kind {
        TriggeredRecordKind::Incident => "Incident Created",
        TriggeredRecordKind::Alert => "Alert Created",
        TriggeredRecordKind::IncidentEpisode => "Incident Episode Created",
        TriggeredRecordKind::AlertEpisode => "Alert Episode Created",
        TriggeredRecordKind::TestPage => "Test Page",
    }
}

/// The column of a run, or of one of its rows, that names the record it was started for.
fn triggered_by_column(kind: TriggeredRecordKind) -> Option<&'static str> {
    match kind {
        TriggeredRecordKind::Incident => Some("triggeredByIncidentId"),
        TriggeredRecordKind::Alert => Some("triggeredByAlertId"),
        TriggeredRecordKind::IncidentEpisode => Some("triggeredByIncidentEpisodeId"),
        TriggeredRecordKind::AlertEpisode => Some("triggeredByAlertEpisodeId"),
        TriggeredRecordKind::TestPage => None,
    }
}

/// The record a row of a run names, and its kind, as a JSON pair read from the row `alias`.
fn triggered_by_json(alias: &str) -> String {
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
fn status_text<T: serde::Serialize>(status: T) -> Result<String, DomainError> {
    decode(serde_json::to_value(status).map_err(super::undecodable)?)
}

/// In-process tracker of recent setup reminders keyed by `(project_id, user_id)`.
type SetupReminderMap = Arc<RwLock<HashMap<(Uuid, Uuid), DateTime<Utc>>>>;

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
    milestones: ProjectMilestonesRelay,
}

/// The secrets are not printed.
impl std::fmt::Debug for PgOnCallStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgOnCallStore").finish_non_exhaustive()
    }
}

impl PgOnCallStore {
    /// A store over `pool`'s database, encrypting with `encryption_secret`
    /// (`ENCRYPTION_SECRET`) and reading what `previous_encryption_secret`
    /// (`ENCRYPTION_SECRET_PREVIOUS`) wrote.
    pub fn new(
        pool: PgPool,
        encryption_secret: impl Into<String>,
        previous_encryption_secret: Option<String>,
    ) -> Self {
        Self {
            pool,
            encryption_secret: encryption_secret.into(),
            previous_encryption_secret: previous_encryption_secret.filter(|s| !s.is_empty()),
            setup_reminders: Arc::new(RwLock::new(HashMap::new())),
            paging_feed: None,
            enterprise_features: Arc::new(CommunityEditionFeatures),
            milestones: ProjectMilestonesRelay::new(),
        }
    }

    /// Wires a shared [`ProjectMilestones`] recorder (`#14805`).
    #[must_use]
    pub fn with_milestones(self, milestones: Arc<ProjectMilestones>) -> Self {
        self.milestones.fill(milestones);
        self
    }

    fn milestones(&self) -> Arc<ProjectMilestones> {
        if let Some(existing) = self.milestones.get() {
            return Arc::clone(existing);
        }
        let created = Arc::new(ProjectMilestones::new(
            self.pool.clone(),
            AccessChangeRelay::new(),
            None,
        ));
        let _ = self.milestones.fill(created);
        self.milestones.get().cloned().unwrap_or_else(|| {
            Arc::new(ProjectMilestones::new(
                self.pool.clone(),
                AccessChangeRelay::new(),
                None,
            ))
        })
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

    async fn begin(&self) -> Result<Transaction<'static, Postgres>, DomainError> {
        self.pool.begin().await.map_err(failed)
    }

    async fn all(&self, sql: &str, id: Uuid) -> Result<Vec<Value>, DomainError> {
        sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)
    }

    async fn one(&self, sql: &str, id: Uuid) -> Result<Option<Value>, DomainError> {
        sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed)
    }

    async fn policies(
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
                       AND o."deletedAt" IS NULL), '[]'::jsonb))
               FROM "OnCallDutyPolicy" p WHERE {filter} AND p."deletedAt" IS NULL
               ORDER BY p."name", p."_id""#
        );
        decode_all(self.all(&sql, id).await?)
    }

    async fn schedules(
        &self,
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
                       WHERE o."onCallDutyPolicyScheduleId" = s."_id" AND o."deletedAt" IS NULL), '[]'::jsonb),
                   'ownerUserIds', COALESCE((SELECT jsonb_agg(u."userId" ORDER BY u."createdAt", u."_id")
                       FROM "OnCallDutyPolicyScheduleOwnerUser" u
                       WHERE u."onCallDutyPolicyScheduleId" = s."_id" AND u."deletedAt" IS NULL), '[]'::jsonb),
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
        let rows: Vec<ScheduleRow> = decode_all(self.all(&sql, id).await?)?;
        rows.into_iter().map(ScheduleRow::into_record).collect()
    }

    async fn overrides(
        &self,
        filter: &str,
        id: Uuid,
    ) -> Result<Vec<StoredUserOverride>, DomainError> {
        let sql = format!(
            r#"SELECT jsonb_build_object('id', o."_id", 'projectId', o."projectId",
                   'overrideUserId', o."overrideUserId", 'routeAlertsToUserId', o."routeAlertsToUserId",
                   'onCallDutyPolicyId', o."onCallDutyPolicyId", 'startsAt', o."startsAt",
                   'endsAt', o."endsAt")
               FROM "OnCallDutyPolicyUserOverride" o WHERE {filter} AND o."deletedAt" IS NULL
               ORDER BY o."startsAt", o."createdAt", o."_id""#
        );
        let rows: Vec<OverrideRow> = decode_all(self.all(&sql, id).await?)?;
        Ok(rows
            .into_iter()
            .map(|row| StoredUserOverride {
                id: row.id,
                project_id: row.project_id,
                record: UserOverrideRecord {
                    override_user_id: row.override_user_id,
                    route_alerts_to_user_id: row.route_alerts_to_user_id,
                    on_call_duty_policy_id: row.on_call_duty_policy_id,
                    starts_at: row.starts_at,
                    ends_at: row.ends_at,
                },
            })
            .collect())
    }

    async fn teams(&self, filter: &str, id: Uuid) -> Result<Vec<TeamRecord>, DomainError> {
        let sql = format!(
            r#"SELECT jsonb_build_object('id', t."_id", 'projectId', t."projectId", 'name', t."name",
                   'createdAt', t."createdAt",
                   'memberUserIds', COALESCE((SELECT jsonb_agg(DISTINCT m."userId")
                       FROM "TeamMember" m WHERE m."teamId" = t."_id" AND m."deletedAt" IS NULL
                       AND m."hasAcceptedInvitation" AND m."userId" IS NOT NULL), '[]'::jsonb))
               FROM "Team" t WHERE {filter} AND t."deletedAt" IS NULL
               ORDER BY t."createdAt", t.xmin::text::bigint, t."_id""#
        );
        decode_all(self.all(&sql, id).await?)
    }

    async fn execution_logs(
        &self,
        filter: &str,
        id: Uuid,
    ) -> Result<Vec<ExecutionLogRecord>, DomainError> {
        let sql = format!("{EXECUTION_LOG_SELECT} WHERE {filter} AND e.\"deletedAt\" IS NULL ORDER BY e.\"createdAt\" DESC, e.\"_id\"");
        let rows: Vec<ExecutionLogRow> = decode_all(self.all(&sql, id).await?)?;
        rows.into_iter().map(ExecutionLogRow::into_record).collect()
    }

    async fn user_logs(
        &self,
        filter: &str,
        id: Uuid,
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
        let rows: Vec<UserLogRow> = decode_all(self.all(&sql, id).await?)?;
        rows.into_iter().map(UserLogRow::into_record).collect()
    }

    async fn user_log_timelines(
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

    /// Writes a schedule's layers and their people as `layers` holds them: layers and people
    /// no longer there are deleted, as Node deletes them.
    async fn write_layers(
        tx: &mut Transaction<'static, Postgres>,
        project_id: Uuid,
        schedule_id: Uuid,
        timezone: Option<&str>,
        layers: &[StoredScheduleLayer],
        hold: bool,
    ) -> Result<(), DomainError> {
        let layer_ids: Vec<Uuid> = layers
            .iter()
            .map(|layer| id_to_write(&layer.id))
            .collect::<Result<_, _>>()?;
        sqlx::query(
            r#"DELETE FROM "OnCallDutyPolicyScheduleLayerUser" WHERE "onCallDutyPolicyScheduleId" = $1
               AND NOT ("onCallDutyPolicyScheduleLayerId" = ANY($2))"#,
        )
        .bind(schedule_id)
        .bind(&layer_ids)
        .execute(&mut **tx)
        .await
        .map_err(failed)?;
        sqlx::query(
            r#"DELETE FROM "OnCallDutyPolicyScheduleLayer" WHERE "onCallDutyPolicyScheduleId" = $1
               AND NOT ("_id" = ANY($2))"#,
        )
        .bind(schedule_id)
        .bind(&layer_ids)
        .execute(&mut **tx)
        .await
        .map_err(failed)?;
        for (layer, layer_id) in layers.iter().zip(&layer_ids) {
            let tz = parse_tz(layer.config.timezone.as_deref().or(timezone));
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" ("_id", "projectId",
                       "onCallDutyPolicyScheduleId", "name", "order", "startsAt", "handOffTime",
                       "rotation", "restrictionTimes", "holidayCalendarId", "version",
                       "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 1, '{SYSTEM_ACTOR}', now(), now())
                   ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                       "order" = EXCLUDED."order", "startsAt" = EXCLUDED."startsAt",
                       "handOffTime" = EXCLUDED."handOffTime", "rotation" = EXCLUDED."rotation",
                       "restrictionTimes" = EXCLUDED."restrictionTimes",
                       "holidayCalendarId" = EXCLUDED."holidayCalendarId",
                       "version" = "OnCallDutyPolicyScheduleLayer"."version" + 1, "updatedAt" = now()"#
            )))
            .bind(layer_id)
            .bind(project_id)
            .bind(schedule_id)
            .bind(fit(&layer.name, 100))
            .bind(layer.order)
            .bind(layer.config.start_date_time_of_layer)
            .bind(layer.config.hand_off_time)
            .bind(rotation_json(layer.config.rotation))
            .bind(restriction_json(&layer.config.restriction_times, tz))
            .bind(optional_id(layer.holiday_calendar_id.as_deref())?)
            .execute(&mut **tx)
            .await
            .map_err(failed)?;
            let user_ids: Vec<Uuid> = layer
                .layer_users
                .iter()
                .map(|user| id_to_write(&user.id))
                .collect::<Result<_, _>>()?;
            sqlx::query(
                r#"DELETE FROM "OnCallDutyPolicyScheduleLayerUser"
                   WHERE "onCallDutyPolicyScheduleLayerId" = $1 AND NOT ("_id" = ANY($2))"#,
            )
            .bind(layer_id)
            .bind(&user_ids)
            .execute(&mut **tx)
            .await
            .map_err(failed)?;
            for (user, row_id) in layer.layer_users.iter().zip(&user_ids) {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "OnCallDutyPolicyScheduleLayerUser" ("_id", "projectId",
                           "onCallDutyPolicyScheduleId", "onCallDutyPolicyScheduleLayerId", "userId",
                           "order", "version", "createdByActorType", "createdAt", "updatedAt")
                       VALUES ($1, $2, $3, $4, $5, $6, 1, '{SYSTEM_ACTOR}', now(), now())
                       ON CONFLICT ("_id") DO UPDATE SET "userId" = EXCLUDED."userId",
                           "order" = EXCLUDED."order",
                           "onCallDutyPolicyScheduleLayerId" = EXCLUDED."onCallDutyPolicyScheduleLayerId",
                           "version" = "OnCallDutyPolicyScheduleLayerUser"."version" + 1,
                           "updatedAt" = now()"#
                )))
                .bind(row_id)
                .bind(project_id)
                .bind(schedule_id)
                .bind(layer_id)
                .bind(id_to_write(&user.user_id)?)
                .bind(user.order)
                .execute(&mut **tx)
                .await
                .map_err(failed)?;
            }
        }
        // `ScheduleLayerChanges.hold`: Node's workers tell who is on call once the change
        // is quiet (`OnCallDutySchedule:TellLayerChanges`). A save of the Layers page holds
        // nothing: it is told at once (`ScheduleLayersSave`).
        if !hold {
            return Ok(());
        }
        sqlx::query(
            r#"UPDATE "OnCallDutyPolicySchedule" SET "shiftConfigVersion" = "shiftConfigVersion" + 1,
                   "rosterRefreshDueAt" = now() + make_interval(secs => $2), "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(schedule_id)
        .bind(LAYER_CHANGE_QUIET_SECONDS as f64)
        .execute(&mut **tx)
        .await
        .map_err(failed)?;
        Ok(())
    }

    /// The methods each channel may page the person on in the project: their own, verified
    /// where the channel is verified (`PagingLadderService.getUsableMethods`).
    async fn usable_methods(
        &self,
        project_id: Uuid,
        user_id: Uuid,
    ) -> Result<BTreeMap<String, BTreeSet<String>>, DomainError> {
        let selects: Vec<String> = METHOD_TABLES.iter().map(MethodTable::usable).collect();
        let rows: Vec<(String, String)> =
            sqlx::query_as(sqlx::AssertSqlSafe(selects.join(" UNION ALL ")))
                .bind(project_id)
                .bind(user_id)
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?;
        let mut usable: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (channel, id) in rows {
            usable.entry(channel).or_default().insert(id);
        }
        Ok(usable)
    }

    /// Replaces the people of a rule, or the schedules it pages one way, with `ids`.
    async fn replace_rule_links(
        tx: &mut Transaction<'static, Postgres>,
        rule: &EscalationRuleRecord,
        table: &str,
        column: &str,
        next_in_rotation: Option<bool>,
        ids: &[Uuid],
    ) -> Result<(), DomainError> {
        let rule_id = id_to_write(&rule.id)?;
        let way = match next_in_rotation {
            Some(next) => format!(r#" AND "pageNextInRotation" = {next}"#),
            None => String::new(),
        };
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"DELETE FROM "{table}" WHERE "onCallDutyPolicyEscalationRuleId" = $1
               AND NOT ("{column}" = ANY($2)){way}"#
        )))
        .bind(rule_id)
        .bind(ids)
        .execute(&mut **tx)
        .await
        .map_err(failed)?;
        let (way_column, way_value) = match next_in_rotation {
            Some(next) => (r#", "pageNextInRotation""#.to_string(), format!(", {next}")),
            None => (String::new(), String::new()),
        };
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("_id", "projectId", "onCallDutyPolicyId",
                   "onCallDutyPolicyEscalationRuleId", "{column}", "version", "createdByActorType",
                   "createdAt", "updatedAt"{way_column})
               SELECT gen_random_uuid(), $3, $4, $1, x.id, 1, '{SYSTEM_ACTOR}', {IN_ORDER}, {IN_ORDER}{way_value}
               FROM unnest($2::uuid[]) WITH ORDINALITY AS x(id, n)
               WHERE NOT EXISTS (SELECT 1 FROM "{table}" o WHERE o."onCallDutyPolicyEscalationRuleId" = $1
                   AND o."{column}" = x.id AND o."deletedAt" IS NULL{way})"#
        )))
        .bind(rule_id)
        .bind(ids)
        .bind(id_to_write(&rule.project_id)?)
        .bind(id_to_write(&rule.on_call_duty_policy_id)?)
        .execute(&mut **tx)
        .await
        .map_err(failed)?;
        Ok(())
    }
}

/// Replaces the teams an owner table names for a record with `ids`.
async fn replace_owner_teams(
    tx: &mut Transaction<'static, Postgres>,
    table: &str,
    owner: &str,
    project_id: Uuid,
    owner_id: Uuid,
    ids: &[Uuid],
) -> Result<(), DomainError> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"DELETE FROM "{table}" WHERE "{owner}" = $1 AND NOT ("teamId" = ANY($2))"#
    )))
    .bind(owner_id)
    .bind(ids)
    .execute(&mut **tx)
    .await
    .map_err(failed)?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ("_id", "projectId", "teamId", "{owner}", "version",
               "createdByActorType", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), $3, x.id, $1, 1, '{SYSTEM_ACTOR}', {IN_ORDER}, {IN_ORDER}
           FROM unnest($2::uuid[]) WITH ORDINALITY AS x(id, n) WHERE NOT EXISTS (SELECT 1 FROM "{table}" o
               WHERE o."{owner}" = $1 AND o."teamId" = x.id AND o."deletedAt" IS NULL)"#
    )))
    .bind(owner_id)
    .bind(ids)
    .bind(project_id)
    .execute(&mut **tx)
    .await
    .map_err(failed)?;
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Layers as Node keeps them
// ---------------------------------------------------------------------------------------

fn parse_tz(name: Option<&str>) -> Tz {
    name.and_then(|name| name.parse::<Tz>().ok())
        .unwrap_or(Tz::UTC)
}

fn unit_name(unit: RotationUnit) -> &'static str {
    match unit {
        RotationUnit::Hour => "Hour",
        RotationUnit::Day => "Day",
        RotationUnit::Week => "Week",
        RotationUnit::Month => "Month",
        RotationUnit::Year => "Year",
    }
}

/// A layer's rotation as Node keeps it (`Recurring`).
fn rotation_json(rotation: RotationInterval) -> Value {
    json!({
        "_type": "Recurring",
        "value": {
            "intervalType": unit_name(rotation.unit),
            "intervalCount": {"_type": "PositiveNumber", "value": rotation.count},
        }
    })
}

fn rotation_of(value: Option<&Value>) -> RotationInterval {
    let value = value.and_then(|v| v.get("value"));
    let unit = match value
        .and_then(|v| v.get("intervalType"))
        .and_then(Value::as_str)
    {
        Some("Hour") => RotationUnit::Hour,
        Some("Week") => RotationUnit::Week,
        Some("Month") => RotationUnit::Month,
        Some("Year") => RotationUnit::Year,
        _ => RotationUnit::Day,
    };
    let count = value
        .and_then(|v| v.get("intervalCount"))
        .and_then(|c| c.get("value").or(Some(c)))
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(1);
    RotationInterval::new(unit, count)
}

/// A time of day on `day` of the restriction week, as Node keeps it in a restriction: a
/// moment on the schedule's clock.
fn moment_json(day: DayOfWeek, time: WallClockTime, tz: Tz) -> Value {
    let (year, month, monday) = RESTRICTION_WEEK;
    let local = NaiveDate::from_ymd_opt(year, month, monday)
        .unwrap_or_default()
        .and_time(time.to_naive_time())
        + Duration::days(day.days_from_monday());
    let at = (local - tz.offset_from_utc_datetime(&local).fix()).and_utc();
    json!({"_type": "DateTime", "value": at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)})
}

/// Where a stored moment is on the schedule's clock: the day and the time of day it is at
/// there (`WeeklyWindowDays.readTimeOnClock`). None when it is no moment.
fn on_clock(value: Option<&Value>, tz: Tz) -> Option<(DayOfWeek, WallClockTime)> {
    let value = value?;
    let text = value.get("value").unwrap_or(value).as_str()?;
    let at = DateTime::parse_from_rfc3339(text).ok()?.with_timezone(&tz);
    let day = DAYS_FROM_MONDAY.get(at.weekday().num_days_from_monday() as usize)?;
    Some((
        *day,
        WallClockTime::new(at.hour(), at.minute(), at.second()),
    ))
}

/// The time of day a stored moment is at on the schedule's clock.
fn time_of(value: Option<&Value>, tz: Tz) -> Option<WallClockTime> {
    on_clock(value, tz).map(|(_, time)| time)
}

fn day_name(day: DayOfWeek) -> Value {
    serde_json::to_value(day).unwrap_or(Value::Null)
}

/// A layer's restriction as Node stores it (`RestrictionTimes.toDatabaseJSON`): its type
/// under its name alone, each time of day a moment on the schedule's clock.
fn restriction_json(times: &RestrictionTimes, tz: Tz) -> Value {
    let monday = DayOfWeek::Monday;
    let day = times.day_restriction_times.map(|day| {
        json!({"startTime": moment_json(monday, day.start_time, tz), "endTime": moment_json(monday, day.end_time, tz)})
    });
    let weekly: Vec<Value> = times
        .weekly_restriction_times
        .iter()
        .map(|w| {
            json!({
                "startDay": day_name(w.start_day),
                "endDay": day_name(w.end_day),
                "startTime": moment_json(w.start_day, w.start_time, tz),
                "endTime": moment_json(w.end_day, w.end_time, tz),
            })
        })
        .collect();
    let restriction_type = match times.restriction_type {
        RestrictionType::None => "None",
        RestrictionType::Daily => "Daily",
        RestrictionType::Weekly => "Weekly",
    };
    json!({
        "_type": "RestrictionTimes",
        "value": {
            "restrictionType": restriction_type,
            "dayRestrictionTimes": day,
            "weeklyRestrictionTimes": weekly,
        }
    })
}

/// A stored restriction, read as `RestrictionTimes.fromJSON` reads it: its type under its
/// name or its older spelling, else the one its hours make it (`inferRestrictionType`).
/// Each end of a weekly window is on the day its moment falls on, on the schedule's clock,
/// as the schedule engine reads it (`WeeklyWindowDays.readWindowOnClock`): the days the
/// window names are not read.
fn restriction_of(value: Option<&Value>, tz: Tz) -> RestrictionTimes {
    let value = value.and_then(|v| v.get("value")).unwrap_or(&Value::Null);
    let day_restriction_times = value.get("dayRestrictionTimes").and_then(|day| {
        Some(DailyRestriction {
            start_time: time_of(day.get("startTime"), tz)?,
            end_time: time_of(day.get("endTime"), tz)?,
        })
    });
    let weekly_restriction_times: Vec<WeeklyRestriction> = value
        .get("weeklyRestrictionTimes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|w| {
            let (start_day, start_time) = on_clock(w.get("startTime"), tz)?;
            let (end_day, end_time) = on_clock(w.get("endTime"), tz)?;
            Some(WeeklyRestriction {
                start_day,
                end_day,
                start_time,
                end_time,
            })
        })
        .collect();
    let type_under = |key: &str| {
        value
            .get(key)
            .and_then(|t| serde_json::from_value::<RestrictionType>(t.clone()).ok())
    };
    let named = type_under("restrictionType").or_else(|| type_under("restictionType"));
    let restriction_type = named.unwrap_or(if !weekly_restriction_times.is_empty() {
        RestrictionType::Weekly
    } else if day_restriction_times.is_some_and(|d| d.start_time != d.end_time) {
        RestrictionType::Daily
    } else {
        RestrictionType::None
    });
    RestrictionTimes {
        restriction_type,
        day_restriction_times,
        weekly_restriction_times,
    }
}

// ---------------------------------------------------------------------------------------
// Rows as they are read
// ---------------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LayerUserRow {
    id: String,
    user_id: String,
    order: i32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LayerRow {
    id: String,
    name: String,
    order: i32,
    starts_at: DateTime<Utc>,
    hand_off_time: DateTime<Utc>,
    rotation: Option<Value>,
    restriction_times: Option<Value>,
    holiday_calendar_id: Option<String>,
    users: Vec<LayerUserRow>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScheduleRow {
    id: String,
    project_id: String,
    name: String,
    timezone: Option<String>,
    covers_only_active_hours: bool,
    roster_off_hours_until: Option<DateTime<Utc>>,
    #[serde(default)]
    current_user_id_on_roster: Option<String>,
    #[serde(default)]
    next_user_id_on_roster: Option<String>,
    #[serde(default)]
    shift_config_version: i64,
    owner_team_ids: Vec<String>,
    #[serde(default)]
    owner_user_ids: Vec<String>,
    #[serde(default)]
    label_ids: Vec<String>,
    layers: Vec<LayerRow>,
}

impl ScheduleRow {
    fn into_record(self) -> Result<OnCallScheduleRecord, DomainError> {
        let tz = parse_tz(self.timezone.as_deref());
        let layers = self
            .layers
            .into_iter()
            .map(|layer| StoredScheduleLayer {
                id: layer.id,
                name: layer.name,
                order: layer.order,
                config: LayerConfig {
                    start_date_time_of_layer: layer.starts_at,
                    hand_off_time: layer.hand_off_time,
                    rotation: rotation_of(layer.rotation.as_ref()),
                    restriction_times: restriction_of(layer.restriction_times.as_ref(), tz),
                    timezone: self.timezone.clone(),
                },
                layer_users: layer
                    .users
                    .into_iter()
                    .map(|user| StoredScheduleLayerUser {
                        id: user.id,
                        user_id: user.user_id,
                        order: user.order,
                    })
                    .collect(),
                holiday_calendar_id: layer.holiday_calendar_id,
            })
            .collect();
        Ok(OnCallScheduleRecord {
            id: self.id,
            project_id: self.project_id,
            name: self.name,
            timezone: self.timezone,
            layers,
            owner_team_ids: self.owner_team_ids,
            owner_user_ids: self.owner_user_ids,
            label_ids: self.label_ids,
            covers_only_active_hours: self.covers_only_active_hours,
            roster_off_hours_until: self.roster_off_hours_until,
            current_user_id_on_roster: self.current_user_id_on_roster,
            next_user_id_on_roster: self.next_user_id_on_roster,
            shift_config_version: self.shift_config_version,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OverrideRow {
    id: String,
    project_id: String,
    override_user_id: String,
    route_alerts_to_user_id: Option<String>,
    on_call_duty_policy_id: Option<String>,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HolidayRow {
    name: String,
    starts_on: String,
    ends_on: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CalendarRow {
    id: String,
    project_id: String,
    name: String,
    calendar_url: Option<String>,
    calendar_host: Option<String>,
    last_read_at: Option<DateTime<Utc>>,
    last_read_attempt_at: Option<DateTime<Utc>>,
    last_read_error: Option<String>,
    last_read_http_status: Option<u16>,
    next_read_at: Option<DateTime<Utc>>,
    holidays: Vec<HolidayRow>,
}

/// A holiday's calendar days (`Holiday.startsOn`, `endsOn`, inclusive `YYYY-MM-DD`), kept as
/// whole calendar days so they are evaluated in the layer/schedule or working-hours timezone
/// (#14086).
fn holiday_of(row: HolidayRow) -> Option<HolidayDates> {
    let starts = NaiveDate::parse_from_str(row.starts_on.trim(), "%Y-%m-%d").ok()?;
    let ends = NaiveDate::parse_from_str(row.ends_on.trim(), "%Y-%m-%d").unwrap_or(starts);
    if ends < starts {
        return None;
    }
    Some(HolidayDates {
        name: Some(row.name).filter(|name| !name.is_empty()),
        starts_on: starts.format("%Y-%m-%d").to_string(),
        ends_on: ends.format("%Y-%m-%d").to_string(),
    })
}

/// The calendar days a holiday covers (`startsOn`, `endsOn`, inclusive `YYYY-MM-DD`).
fn holiday_days(holiday: &HolidayDates) -> (String, String) {
    let starts = holiday.starts_on.trim().to_string();
    let ends = if holiday.ends_on.trim().is_empty() {
        starts.clone()
    } else {
        holiday.ends_on.trim().to_string()
    };
    (starts, ends)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OnCallRuleRow {
    id: String,
    project_id: String,
    name: String,
    is_enabled: bool,
    when_to_page: String,
    working_hours: Option<Value>,
    working_hours_timezone: Option<String>,
    working_hours_holiday_calendar_id: Option<String>,
    ai_hold_time_in_minutes: Option<i32>,
    on_call_duty_policy_ids: Vec<String>,
}

fn on_call_rule_tables(kind: OnCallRuleKind) -> (&'static str, &'static str, &'static str) {
    match kind {
        OnCallRuleKind::Incident => (
            "IncidentOnCallRule",
            "IncidentOnCallRuleOnCallDutyPolicy",
            "incidentOnCallRuleId",
        ),
        OnCallRuleKind::Alert => (
            "AlertOnCallRule",
            "AlertOnCallRuleOnCallDutyPolicy",
            "alertOnCallRuleId",
        ),
        OnCallRuleKind::IncidentEpisode => (
            "IncidentEpisodeOnCallRule",
            "IncidentEpisodeOnCallRuleOnCallDutyPolicy",
            "incidentEpisodeOnCallRuleId",
        ),
        OnCallRuleKind::AlertEpisode => (
            "AlertEpisodeOnCallRule",
            "AlertEpisodeOnCallRuleOnCallDutyPolicy",
            "alertEpisodeOnCallRuleId",
        ),
    }
}

fn when_to_page_str(when: OnCallRuleWhenToPage) -> &'static str {
    match when {
        OnCallRuleWhenToPage::RightAway => "Right Away",
        OnCallRuleWhenToPage::WorkingHours => "Working Hours",
        OnCallRuleWhenToPage::AfterOneUptimeAi => "After OneUptime AI",
    }
}

fn when_to_page_of(raw: &str) -> OnCallRuleWhenToPage {
    match raw {
        "Working Hours" => OnCallRuleWhenToPage::WorkingHours,
        "After OneUptime AI" => OnCallRuleWhenToPage::AfterOneUptimeAi,
        _ => OnCallRuleWhenToPage::RightAway,
    }
}

fn on_call_rule_of(kind: OnCallRuleKind, row: OnCallRuleRow) -> OnCallRuleRecord {
    let tz: Tz = row
        .working_hours_timezone
        .as_deref()
        .and_then(|z| z.trim().parse::<Tz>().ok())
        .unwrap_or(ou_tz::UTC);
    let working_hours = row
        .working_hours
        .as_ref()
        .map(|val| restriction_of(Some(val), tz));
    OnCallRuleRecord {
        id: row.id.to_lowercase(),
        project_id: row.project_id.to_lowercase(),
        kind,
        name: row.name,
        is_enabled: row.is_enabled,
        when_to_page: when_to_page_of(&row.when_to_page),
        working_hours,
        working_hours_timezone: row.working_hours_timezone,
        working_hours_holiday_calendar_id: row
            .working_hours_holiday_calendar_id
            .map(|id| id.to_lowercase()),
        ai_hold_time_in_minutes: row
            .ai_hold_time_in_minutes
            .and_then(|v| u32::try_from(v).ok()),
        on_call_duty_policy_ids: row
            .on_call_duty_policy_ids
            .into_iter()
            .map(|id| id.to_lowercase())
            .collect(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExecutionLogRow {
    id: String,
    project_id: String,
    on_call_duty_policy_id: Option<String>,
    triggered_by: (String, String),
    trigger_title: Option<String>,
    status: String,
    status_message: String,
    last_executed_escalation_rule_order: Option<i32>,
    last_executed_escalation_rule_id: Option<String>,
    last_escalation_rule_executed_at: Option<DateTime<Utc>>,
    execute_next_escalation_rule_in_minutes: Option<i64>,
    on_call_policy_execution_repeat_count: i64,
    user_notification_event_count: i64,
    paging_starts_at: Option<DateTime<Utc>>,
    acknowledged_by_user_id: Option<String>,
    acknowledged_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    passed_on_user_ids: Vec<String>,
    test_page_record_kind: Option<String>,
    created_by_user_id: Option<String>,
    #[serde(default)]
    walks_escalation: bool,
    #[serde(default)]
    is_observer_page: bool,
    #[serde(default)]
    triggered_by_workflow_id: Option<String>,
    #[serde(default)]
    triggered_by_workflow_name: Option<String>,
}

fn record_kind_of(name: &str) -> TriggeredRecordKind {
    match name {
        "incident" => TriggeredRecordKind::Incident,
        "alert" => TriggeredRecordKind::Alert,
        "incidentEpisode" => TriggeredRecordKind::IncidentEpisode,
        "alertEpisode" => TriggeredRecordKind::AlertEpisode,
        _ => TriggeredRecordKind::TestPage,
    }
}

fn parse_status<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, DomainError> {
    decode(Value::String(text.to_string()))
}

impl ExecutionLogRow {
    /// A run as this crate reads it. Node keeps the count of people paged, who passed the
    /// page on, and the title of what was paged about in no column of the run: they are its
    /// pages that went out, its timeline's passed-on lines, and its record's title (a test
    /// page's message). A test page names no record: it is its own.
    fn into_record(self) -> Result<ExecutionLogRecord, DomainError> {
        let (kind, record_id) = self.triggered_by;
        let record_kind = record_kind_of(&kind);
        let is_test_page = self.test_page_record_kind.is_some();
        Ok(ExecutionLogRecord {
            record_kind: if is_test_page {
                TriggeredRecordKind::TestPage
            } else {
                record_kind
            },
            record_id: if is_test_page {
                self.id.clone()
            } else {
                record_id
            },
            id: self.id,
            project_id: self.project_id,
            on_call_duty_policy_id: self.on_call_duty_policy_id.unwrap_or_default(),
            trigger_title: self.trigger_title.unwrap_or_default(),
            status: parse_status::<OnCallDutyPolicyStatus>(&self.status)?,
            status_message: self.status_message,
            last_executed_escalation_rule_order: self
                .last_executed_escalation_rule_order
                .unwrap_or(0),
            last_executed_escalation_rule_id: self.last_executed_escalation_rule_id,
            last_escalation_rule_executed_at: self.last_escalation_rule_executed_at,
            execute_next_escalation_rule_in_minutes: self
                .execute_next_escalation_rule_in_minutes
                .unwrap_or(0),
            executed_policy_repeats: u32::try_from(self.on_call_policy_execution_repeat_count - 1)
                .unwrap_or(0),
            user_notification_event_count: u32::try_from(self.user_notification_event_count)
                .unwrap_or(0),
            wait_until: self.paging_starts_at,
            acknowledged_by_user_id: self.acknowledged_by_user_id,
            acknowledged_at: self.acknowledged_at,
            created_at: self.created_at,
            passed_on_user_ids: self.passed_on_user_ids,
            is_test_page,
            started_by_user_id: self.created_by_user_id,
            walks_escalation: self.walks_escalation,
            is_observer_page: self.is_observer_page,
            triggered_by_workflow_id: self.triggered_by_workflow_id,
            triggered_by_workflow_name: self.triggered_by_workflow_name,
        })
    }
}

const EXECUTION_LOG_SELECT: &str = r#"SELECT jsonb_build_object('id', e."_id",
        'projectId', e."projectId", 'onCallDutyPolicyId', e."onCallDutyPolicyId",
        'triggeredBy', CASE WHEN e."triggeredByIncidentId" IS NOT NULL THEN jsonb_build_array('incident', e."triggeredByIncidentId")
            WHEN e."triggeredByAlertId" IS NOT NULL THEN jsonb_build_array('alert', e."triggeredByAlertId")
            WHEN e."triggeredByIncidentEpisodeId" IS NOT NULL THEN jsonb_build_array('incidentEpisode', e."triggeredByIncidentEpisodeId")
            WHEN e."triggeredByAlertEpisodeId" IS NOT NULL THEN jsonb_build_array('alertEpisode', e."triggeredByAlertEpisodeId")
            ELSE jsonb_build_array('testPage', e."_id") END,
        'triggerTitle', COALESCE(e."pageMessage",
            (SELECT i."title" FROM "Incident" i WHERE i."_id" = e."triggeredByIncidentId"),
            (SELECT a."title" FROM "Alert" a WHERE a."_id" = e."triggeredByAlertId"),
            (SELECT x."title" FROM "IncidentEpisode" x WHERE x."_id" = e."triggeredByIncidentEpisodeId"),
            (SELECT y."title" FROM "AlertEpisode" y WHERE y."_id" = e."triggeredByAlertEpisodeId")),
        'status', e."status", 'statusMessage', e."statusMessage",
        'lastExecutedEscalationRuleOrder', e."lastExecutedEscalationRuleOrder",
        'lastExecutedEscalationRuleId', e."lastExecutedEscalationRuleId",
        'lastEscalationRuleExecutedAt', e."lastEscalationRuleExecutedAt",
        'executeNextEscalationRuleInMinutes', e."executeNextEscalationRuleInMinutes",
        'onCallPolicyExecutionRepeatCount', e."onCallPolicyExecutionRepeatCount",
        'userNotificationEventCount', (SELECT COUNT(*) FROM "UserOnCallLog" u
            WHERE u."onCallDutyPolicyExecutionLogId" = e."_id" AND u."deletedAt" IS NULL
            AND u."mergedIntoUserOnCallLogId" IS NULL AND u."status" <> 'Error'),
        'pagingStartsAt', e."pagingStartsAt",
        'acknowledgedByUserId', e."acknowledgedByUserId", 'acknowledgedAt', e."acknowledgedAt",
        'createdAt', e."createdAt",
        'passedOnUserIds', COALESCE((SELECT jsonb_agg(DISTINCT t."alertSentToUserId")
            FROM "OnCallDutyPolicyExecutionLogTimeline" t
            WHERE t."onCallDutyPolicyExecutionLogId" = e."_id" AND t."status" = 'Passed On'
            AND t."alertSentToUserId" IS NOT NULL AND t."deletedAt" IS NULL), '[]'::jsonb),
        'testPageRecordKind', e."testPageRecordKind", 'createdByUserId', e."createdByUserId",
        'walksEscalation', COALESCE(e."testPageWalksEscalation", false),
        'isObserverPage', COALESCE(e."isObserverPage", false),
        'triggeredByWorkflowId', e."triggeredByWorkflowId",
        'triggeredByWorkflowName', e."triggeredByWorkflowName")
    FROM "OnCallDutyPolicyExecutionLog" e"#;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UserLogRow {
    id: String,
    project_id: String,
    user_id: String,
    execution_log_id: String,
    escalation_rule_id: Option<String>,
    triggered_by: (String, String),
    status: String,
    status_message: Option<String>,
    merged_into_user_on_call_log_id: Option<String>,
    acknowledged_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    #[serde(default)]
    is_observer_page: bool,
}

impl UserLogRow {
    /// A page as this crate reads it. Node keeps when a page was acknowledged, and when an
    /// observer said they saw it, in one column (`acknowledgedAt`,
    /// `OnCallObserverPageSeen`): an observer run's page (or one still open) was seen; a
    /// non-observer page that ended `Completed` was acknowledged.
    fn into_record(self) -> Result<UserOnCallLogRecord, DomainError> {
        let status = parse_status::<UserNotificationExecutionStatus>(&self.status)?;
        let acknowledged =
            !self.is_observer_page && status == UserNotificationExecutionStatus::Completed;
        Ok(UserOnCallLogRecord {
            id: self.id,
            project_id: self.project_id,
            user_id: self.user_id,
            record_kind: record_kind_of(&self.triggered_by.0),
            record_id: self.triggered_by.1,
            execution_log_id: self.execution_log_id,
            escalation_rule_id: self.escalation_rule_id,
            status,
            merged_into_user_on_call_log_id: self.merged_into_user_on_call_log_id,
            status_message: self.status_message,
            seen_at: self.acknowledged_at.filter(|_| !acknowledged),
            acknowledged_at: self.acknowledged_at.filter(|_| acknowledged),
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

#[async_trait]
impl OnCallStore for PgOnCallStore {
    async fn get_policy(&self, policy_id: &str) -> Result<Option<OnCallPolicyRecord>, DomainError> {
        let Some(id) = uuid_of(policy_id) else {
            return Ok(None);
        };
        Ok(self
            .policies(r#"p."_id" = $1"#, id)
            .await?
            .into_iter()
            .next())
    }

    async fn list_policies(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallPolicyRecord>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        self.policies(r#"p."projectId" = $1"#, id).await
    }

    /// Writes the policy's name, its repeats and its owner teams. Node keeps no working
    /// hours on a policy (an on-call rule pages during them): a policy is read with none.
    async fn upsert_policy(&self, policy: OnCallPolicyRecord) -> Result<(), DomainError> {
        let id = id_to_write(&policy.id)?;
        let project_id = id_to_write(&policy.project_id)?;
        let mut tx = self.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug",
                   "repeatPolicyIfNoOneAcknowledges", "repeatPolicyIfNoOneAcknowledgesNoOfTimes",
                   "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, 1, '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                   "repeatPolicyIfNoOneAcknowledges" = EXCLUDED."repeatPolicyIfNoOneAcknowledges",
                   "repeatPolicyIfNoOneAcknowledgesNoOfTimes" = EXCLUDED."repeatPolicyIfNoOneAcknowledgesNoOfTimes",
                   "version" = "OnCallDutyPolicy"."version" + 1, "updatedAt" = now()"#
        )))
        .bind(id)
        .bind(project_id)
        .bind(fit(&policy.name, 100))
        .bind(Slug::get_slug(&policy.name, Some(100)))
        .bind(policy.repeat_policy_if_no_one_acknowledges)
        .bind(i32::try_from(policy.repeat_policy_if_no_one_acknowledges_no_of_times).unwrap_or(i32::MAX))
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        let teams = ids_to_write(&policy.owner_team_ids)?;
        replace_owner_teams(
            &mut tx,
            "OnCallDutyPolicyOwnerTeam",
            "onCallDutyPolicyId",
            project_id,
            id,
            &teams,
        )
        .await?;
        tx.commit().await.map_err(failed)
    }

    async fn list_escalation_rules(
        &self,
        policy_id: &str,
    ) -> Result<Vec<EscalationRuleRecord>, DomainError> {
        let Some(id) = uuid_of(policy_id) else {
            return Ok(Vec::new());
        };
        let rows = self
            .all(
                r#"SELECT jsonb_build_object('id', r."_id", 'projectId', r."projectId",
                       'onCallDutyPolicyId', r."onCallDutyPolicyId", 'name', r."name",
                       'order', r."order", 'escalateAfterInMinutes', COALESCE(r."escalateAfterInMinutes", 0),
                       'userIds', COALESCE((SELECT jsonb_agg(u."userId" ORDER BY u."createdAt", u."_id")
                           FROM "OnCallDutyPolicyEscalationRuleUser" u
                           WHERE u."onCallDutyPolicyEscalationRuleId" = r."_id" AND u."deletedAt" IS NULL
                           AND u."userId" IS NOT NULL), '[]'::jsonb),
                       'teamIds', COALESCE((SELECT jsonb_agg(t."teamId" ORDER BY t."createdAt", t."_id")
                           FROM "OnCallDutyPolicyEscalationRuleTeam" t
                           WHERE t."onCallDutyPolicyEscalationRuleId" = r."_id" AND t."deletedAt" IS NULL
                           AND t."teamId" IS NOT NULL), '[]'::jsonb),
                       'scheduleIds', COALESCE((SELECT jsonb_agg(s."onCallDutyPolicyScheduleId" ORDER BY s."createdAt", s."_id")
                           FROM "OnCallDutyPolicyEscalationRuleSchedule" s
                           WHERE s."onCallDutyPolicyEscalationRuleId" = r."_id" AND s."deletedAt" IS NULL
                           AND NOT s."pageNextInRotation" AND s."onCallDutyPolicyScheduleId" IS NOT NULL), '[]'::jsonb),
                       'nextInRotationScheduleIds', COALESCE((SELECT jsonb_agg(s."onCallDutyPolicyScheduleId" ORDER BY s."createdAt", s."_id")
                           FROM "OnCallDutyPolicyEscalationRuleSchedule" s
                           WHERE s."onCallDutyPolicyEscalationRuleId" = r."_id" AND s."deletedAt" IS NULL
                           AND s."pageNextInRotation" AND s."onCallDutyPolicyScheduleId" IS NOT NULL), '[]'::jsonb))
                   FROM "OnCallDutyPolicyEscalationRule" r
                   WHERE r."onCallDutyPolicyId" = $1 AND r."deletedAt" IS NULL
                   ORDER BY r."order", r."_id""#,
                id,
            )
            .await?;
        decode_all(rows)
    }

    async fn upsert_escalation_rule(&self, rule: EscalationRuleRecord) -> Result<(), DomainError> {
        let mut tx = self.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "projectId", "onCallDutyPolicyId",
                   "name", "order", "escalateAfterInMinutes", "version", "createdByActorType",
                   "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, 1, '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name", "order" = EXCLUDED."order",
                   "escalateAfterInMinutes" = EXCLUDED."escalateAfterInMinutes",
                   "version" = "OnCallDutyPolicyEscalationRule"."version" + 1, "updatedAt" = now()"#
        )))
        .bind(id_to_write(&rule.id)?)
        .bind(id_to_write(&rule.project_id)?)
        .bind(id_to_write(&rule.on_call_duty_policy_id)?)
        .bind(fit(&rule.name, 100))
        .bind(rule.order)
        .bind(i32::try_from(rule.escalate_after_in_minutes).unwrap_or(i32::MAX))
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        let users = ids_to_write(&rule.user_ids)?;
        Self::replace_rule_links(
            &mut tx,
            &rule,
            "OnCallDutyPolicyEscalationRuleUser",
            "userId",
            None,
            &users,
        )
        .await?;
        let teams = ids_to_write(&rule.team_ids)?;
        Self::replace_rule_links(
            &mut tx,
            &rule,
            "OnCallDutyPolicyEscalationRuleTeam",
            "teamId",
            None,
            &teams,
        )
        .await?;
        let schedules = ids_to_write(&rule.schedule_ids)?;
        Self::replace_rule_links(
            &mut tx,
            &rule,
            "OnCallDutyPolicyEscalationRuleSchedule",
            "onCallDutyPolicyScheduleId",
            Some(false),
            &schedules,
        )
        .await?;
        let next = ids_to_write(&rule.next_in_rotation_schedule_ids)?;
        Self::replace_rule_links(
            &mut tx,
            &rule,
            "OnCallDutyPolicyEscalationRuleSchedule",
            "onCallDutyPolicyScheduleId",
            Some(true),
            &next,
        )
        .await?;
        tx.commit().await.map_err(failed)
    }

    /// Deletes the rule and whom it pages, as Node deletes them.
    async fn delete_escalation_rule(
        &self,
        policy_id: &str,
        rule_id: &str,
    ) -> Result<bool, DomainError> {
        let (Some(policy_id), Some(rule_id)) = (uuid_of(policy_id), uuid_of(rule_id)) else {
            return Ok(false);
        };
        let mut tx = self.begin().await?;
        for table in [
            "OnCallDutyPolicyEscalationRuleUser",
            "OnCallDutyPolicyEscalationRuleTeam",
            "OnCallDutyPolicyEscalationRuleSchedule",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"DELETE FROM "{table}" WHERE "onCallDutyPolicyEscalationRuleId" = $1
                   AND "onCallDutyPolicyId" = $2"#
            )))
            .bind(rule_id)
            .bind(policy_id)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        }
        let done = sqlx::query(
            r#"DELETE FROM "OnCallDutyPolicyEscalationRule" WHERE "_id" = $1 AND "onCallDutyPolicyId" = $2"#,
        )
        .bind(rule_id)
        .bind(policy_id)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        tx.commit().await.map_err(failed)?;
        Ok(done.rows_affected() > 0)
    }

    async fn get_schedule(
        &self,
        schedule_id: &str,
    ) -> Result<Option<OnCallScheduleRecord>, DomainError> {
        let Some(id) = uuid_of(schedule_id) else {
            return Ok(None);
        };
        Ok(self
            .schedules(r#"s."_id" = $1"#, id)
            .await?
            .into_iter()
            .next())
    }

    async fn list_schedules(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallScheduleRecord>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        self.schedules(r#"s."projectId" = $1"#, id).await
    }

    async fn upsert_schedule(&self, schedule: OnCallScheduleRecord) -> Result<(), DomainError> {
        let id = id_to_write(&schedule.id)?;
        let project_id = id_to_write(&schedule.project_id)?;
        let mut tx = self.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "timezone",
                   "coversOnlyActiveHours", "rosterOffHoursUntil", "version", "createdByActorType",
                   "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, 1, '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                   "timezone" = EXCLUDED."timezone",
                   "coversOnlyActiveHours" = EXCLUDED."coversOnlyActiveHours",
                   "rosterOffHoursUntil" = EXCLUDED."rosterOffHoursUntil",
                   "version" = "OnCallDutyPolicySchedule"."version" + 1, "updatedAt" = now()"#
        )))
        .bind(id)
        .bind(project_id)
        .bind(fit(&schedule.name, 100))
        .bind(Slug::get_slug(&schedule.name, Some(100)))
        .bind(&schedule.timezone)
        .bind(schedule.covers_only_active_hours)
        .bind(schedule.roster_off_hours_until)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        let teams = ids_to_write(&schedule.owner_team_ids)?;
        replace_owner_teams(
            &mut tx,
            "OnCallDutyPolicyScheduleOwnerTeam",
            "onCallDutyPolicyScheduleId",
            project_id,
            id,
            &teams,
        )
        .await?;
        let owner_users = ids_to_write(&schedule.owner_user_ids)?;
        sqlx::query(
            r#"DELETE FROM "OnCallDutyPolicyScheduleOwnerUser"
               WHERE "onCallDutyPolicyScheduleId" = $1 AND NOT ("userId" = ANY($2))"#,
        )
        .bind(id)
        .bind(&owner_users)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        if !owner_users.is_empty() {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "OnCallDutyPolicyScheduleOwnerUser" (
                       "_id", "projectId", "onCallDutyPolicyScheduleId", "userId",
                       "isOwnerNotified", "version", "createdByActorType", "createdAt", "updatedAt"
                   )
                   SELECT gen_random_uuid(), $1, $2, x.id, false, 1, '{SYSTEM_ACTOR}', {IN_ORDER}, {IN_ORDER}
                   FROM unnest($3::uuid[]) WITH ORDINALITY AS x(id, n)
                   WHERE NOT EXISTS (
                       SELECT 1 FROM "OnCallDutyPolicyScheduleOwnerUser" o
                       WHERE o."onCallDutyPolicyScheduleId" = $2 AND o."userId" = x.id AND o."deletedAt" IS NULL
                   )"#
            )))
            .bind(project_id)
            .bind(id)
            .bind(&owner_users)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        }
        let label_uuids = ids_to_write(&schedule.label_ids)?;
        sqlx::query(
            r#"DELETE FROM "OnCallDutyPolicyScheduleLabel"
               WHERE "onCallDutyPolicyScheduleId" = $1 AND NOT ("labelId" = ANY($2))"#,
        )
        .bind(id)
        .bind(&label_uuids)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        if !label_uuids.is_empty() {
            sqlx::query(
                r#"INSERT INTO "OnCallDutyPolicyScheduleLabel" ("onCallDutyPolicyScheduleId", "labelId")
                   SELECT $1, x.id
                   FROM unnest($2::uuid[]) AS x(id)
                   ON CONFLICT DO NOTHING"#,
            )
            .bind(id)
            .bind(&label_uuids)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        }
        Self::write_layers(
            &mut tx,
            project_id,
            id,
            schedule.timezone.as_deref(),
            &schedule.layers,
            true,
        )
        .await?;
        tx.commit().await.map_err(failed)
    }

    /// Saves the layers only if they are still as the save read them: the schedule's row is
    /// held for the save, so two saves at once are one after the other, and the second is
    /// refused (`ScheduleLayersSave`).
    async fn compare_and_save_schedule_layers(
        &self,
        schedule_id: &str,
        expected_version: &str,
        new_layers: Vec<StoredScheduleLayer>,
    ) -> Result<ScheduleLayersState, DomainError> {
        let not_found = || DomainError::NotFound("On-call schedule not found.".to_string());
        let id = uuid_of(schedule_id).ok_or_else(not_found)?;
        let mut tx = self.begin().await?;
        let held: Option<(Uuid, Option<String>)> = sqlx::query_as(
            r#"SELECT "projectId", "timezone" FROM "OnCallDutyPolicySchedule"
               WHERE "_id" = $1 AND "deletedAt" IS NULL FOR UPDATE"#,
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(failed)?;
        let (project_id, timezone) = held.ok_or_else(not_found)?;
        let current = self
            .get_schedule(schedule_id)
            .await?
            .ok_or_else(not_found)?;
        if ScheduleLayersSaveUtil::get_version(&schedule_layers_state_of(&current))
            != expected_version
        {
            return Err(DomainError::Conflict(
                SCHEDULE_LAYERS_CONFLICT_MESSAGE.to_string(),
            ));
        }
        Self::write_layers(
            &mut tx,
            project_id,
            id,
            timezone.as_deref(),
            &new_layers,
            false,
        )
        .await?;
        tx.commit().await.map_err(failed)?;
        let saved = self
            .get_schedule(schedule_id)
            .await?
            .ok_or_else(not_found)?;
        Ok(schedule_layers_state_of(&saved))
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
        let Some(id) = uuid_of(schedule_id) else {
            return Ok(());
        };
        sqlx::query(
            r#"UPDATE "OnCallDutyPolicySchedule"
               SET "currentUserIdOnRoster" = $2,
                   "nextUserIdOnRoster" = $3,
                   "rosterStartAt" = $4,
                   "rosterHandoffAt" = $5,
                   "rosterOffHoursUntil" = $6,
                   "shiftConfigVersion" = COALESCE("shiftConfigVersion", 0) + 1,
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(optional_id(current_user_id.as_deref())?)
        .bind(optional_id(next_user_id.as_deref())?)
        .bind(roster_start_at)
        .bind(roster_handoff_at)
        .bind(roster_off_hours_until)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn resolve_label_names(
        &self,
        project_id: &str,
        label_ids: &[String],
    ) -> Result<HashMap<String, String>, DomainError> {
        let Some(pid) = uuid_of(project_id) else {
            return Ok(HashMap::new());
        };
        let uuids: Vec<Uuid> = label_ids.iter().filter_map(|s| uuid_of(s)).collect();
        if uuids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows: Vec<(Uuid, String)> = sqlx::query_as(
            r#"SELECT "_id", "name"
               FROM "Label"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(&uuids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok(rows
            .into_iter()
            .map(|(id, name)| (id.to_string().to_lowercase(), name))
            .collect())
    }

    /// `ProjectScopedReferenceValidator.findProjectMemberIds`: a `TeamMember` row in any of
    /// the project's teams, an invitation still pending included.
    async fn find_project_member_ids(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<HashSet<String>, DomainError> {
        let Some(project_id) = uuid_of(project_id) else {
            return Ok(HashSet::new());
        };
        let ids: Vec<Uuid> = user_ids.iter().filter_map(|id| uuid_of(id)).collect();
        let found: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "userId" FROM "TeamMember" WHERE "projectId" = $1
               AND "userId" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&ids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok(found.into_iter().map(|id| id.to_string()).collect())
    }

    async fn list_overrides(
        &self,
        project_id: &str,
    ) -> Result<Vec<StoredUserOverride>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        self.overrides(r#"o."projectId" = $1"#, id).await
    }

    async fn get_override(
        &self,
        override_id: &str,
    ) -> Result<Option<StoredUserOverride>, DomainError> {
        let Some(id) = uuid_of(override_id) else {
            return Ok(None);
        };
        Ok(self
            .overrides(r#"o."_id" = $1"#, id)
            .await?
            .into_iter()
            .next())
    }

    async fn upsert_override(&self, ov: StoredUserOverride) -> Result<(), DomainError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "OnCallDutyPolicyUserOverride" ("_id", "projectId", "onCallDutyPolicyId",
                   "overrideUserId", "routeAlertsToUserId", "startsAt", "endsAt", "version",
                   "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, 1, '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "onCallDutyPolicyId" = EXCLUDED."onCallDutyPolicyId",
                   "overrideUserId" = EXCLUDED."overrideUserId",
                   "routeAlertsToUserId" = EXCLUDED."routeAlertsToUserId",
                   "startsAt" = EXCLUDED."startsAt", "endsAt" = EXCLUDED."endsAt",
                   "version" = "OnCallDutyPolicyUserOverride"."version" + 1, "updatedAt" = now()"#
        )))
        .bind(id_to_write(&ov.id)?)
        .bind(id_to_write(&ov.project_id)?)
        .bind(optional_id(ov.record.on_call_duty_policy_id.as_deref())?)
        .bind(id_to_write(&ov.record.override_user_id)?)
        .bind(optional_id(ov.record.route_alerts_to_user_id.as_deref())?)
        .bind(ov.record.starts_at)
        .bind(ov.record.ends_at)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn list_time_logs(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallTimeLogRecord>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let rows = self
            .all(
                r#"SELECT jsonb_build_object('id', l."_id", 'projectId', l."projectId",
                       'userId', l."userId", 'onCallDutyPolicyId', l."onCallDutyPolicyId",
                       'startsAt', l."startsAt", 'endsAt', l."endsAt")
                   FROM "OnCallDutyPolicyTimeLog" l WHERE l."projectId" = $1 AND l."deletedAt" IS NULL
                   ORDER BY l."startsAt", l."_id""#,
                id,
            )
            .await?;
        decode_all(rows)
    }

    async fn upsert_time_log(&self, log: OnCallTimeLogRecord) -> Result<(), DomainError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "OnCallDutyPolicyTimeLog" ("_id", "projectId", "userId",
                   "onCallDutyPolicyId", "startsAt", "endsAt", "version", "createdByActorType",
                   "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, 1, '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "userId" = EXCLUDED."userId",
                   "onCallDutyPolicyId" = EXCLUDED."onCallDutyPolicyId",
                   "startsAt" = EXCLUDED."startsAt", "endsAt" = EXCLUDED."endsAt",
                   "version" = "OnCallDutyPolicyTimeLog"."version" + 1, "updatedAt" = now()"#
        )))
        .bind(id_to_write(&log.id)?)
        .bind(id_to_write(&log.project_id)?)
        .bind(id_to_write(&log.user_id)?)
        .bind(optional_id(log.on_call_duty_policy_id.as_deref())?)
        .bind(log.starts_at)
        .bind(log.ends_at)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn get_team(&self, team_id: &str) -> Result<Option<TeamRecord>, DomainError> {
        let Some(id) = uuid_of(team_id) else {
            return Ok(None);
        };
        Ok(self.teams(r#"t."_id" = $1"#, id).await?.into_iter().next())
    }

    async fn list_teams(&self, project_id: &str) -> Result<Vec<TeamRecord>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        self.teams(r#"t."projectId" = $1"#, id).await
    }

    /// Writes the team and its members, each a member who accepted the invitation.
    async fn upsert_team(&self, team: TeamRecord) -> Result<(), DomainError> {
        let id = id_to_write(&team.id)?;
        let project_id = id_to_write(&team.project_id)?;
        let members = ids_to_write(&team.member_user_ids)?;
        let mut tx = self.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version",
                   "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, 1, '{SYSTEM_ACTOR}', $5, $5)
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                   "version" = "Team"."version" + 1, "updatedAt" = now()"#
        )))
        .bind(id)
        .bind(project_id)
        .bind(fit(&team.name, 100))
        .bind(Slug::get_slug(&team.name, Some(100)))
        .bind(team.created_at)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        sqlx::query(r#"DELETE FROM "TeamMember" WHERE "teamId" = $1 AND NOT ("userId" = ANY($2))"#)
            .bind(id)
            .bind(&members)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "TeamMember" ("_id", "teamId", "projectId", "userId",
                   "hasAcceptedInvitation", "invitationAcceptedAt", "version", "createdByActorType",
                   "createdAt", "updatedAt")
               SELECT gen_random_uuid(), $1, $2, x.id, true, now(), 1, '{SYSTEM_ACTOR}', {IN_ORDER}, {IN_ORDER}
               FROM unnest($3::uuid[]) WITH ORDINALITY AS x(id, n) WHERE NOT EXISTS (SELECT 1 FROM "TeamMember" m
                   WHERE m."teamId" = $1 AND m."userId" = x.id AND m."deletedAt" IS NULL)"#
        )))
        .bind(id)
        .bind(project_id)
        .bind(&members)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        tx.commit().await.map_err(failed)
    }

    async fn get_user_readiness(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Option<UserReadinessProfile>, DomainError> {
        let (Some(project_id), Some(user_id)) = (uuid_of(project_id), uuid_of(user_id)) else {
            return Ok(None);
        };
        let found = self
            .read_readiness(project_id, Whom::Members(Some(user_id)))
            .await?;
        Ok(found.into_iter().next().map(|facts| facts.profile))
    }

    async fn list_user_readiness(
        &self,
        project_id: &str,
    ) -> Result<Vec<UserReadinessProfile>, DomainError> {
        let Some(project_id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let found = self.read_readiness(project_id, Whom::Members(None)).await?;
        Ok(found.into_iter().map(|facts| facts.profile).collect())
    }

    async fn readiness_facts(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<Vec<ReadinessFacts>, DomainError> {
        let Some(project_id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let user_ids: Vec<Uuid> = user_ids.iter().filter_map(|id| uuid_of(id)).collect();
        self.read_readiness(project_id, Whom::People(&user_ids))
            .await
    }

    async fn get_project_readiness_settings(
        &self,
        project_id: &str,
    ) -> Result<ProjectReadinessSettings, DomainError> {
        let Some(project_id) = uuid_of(project_id) else {
            return Ok(ProjectReadinessSettings::default());
        };
        type SettingsRow = (bool, bool, bool, bool, bool, bool, bool);
        let row: Option<SettingsRow> = sqlx::query_as(
            r#"SELECT COALESCE(NOT "disableOnCallNotificationFallback", true),
                      COALESCE("requirePhoneMethodForOnCall", false),
                      "enableSmsNotifications", "enableCallNotifications",
                      "enableWhatsAppNotifications", "enableTelegramNotifications",
                      COALESCE((SELECT g."disablePushNotifications" FROM "GlobalConfig" g
                                WHERE g."_id" = $2 AND g."deletedAt" IS NULL), false)
               FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        Ok(row.map_or_else(
            ProjectReadinessSettings::default,
            |(fallback, phone_required, sms, call, whatsapp, telegram, push_off)| {
                ProjectReadinessSettings {
                    is_fallback_enabled: fallback,
                    require_phone_method_for_on_call: phone_required,
                    enable_sms_notifications: sms,
                    enable_call_notifications: call,
                    enable_whatsapp_notifications: whatsapp,
                    enable_telegram_notifications: telegram,
                    is_push_turned_off_on_server: push_off,
                }
            },
        ))
    }

    async fn upsert_user_readiness(
        &self,
        profile: UserReadinessProfile,
    ) -> Result<(), DomainError> {
        let project_id = id_to_write(&profile.project_id)?;
        let user_id = id_to_write(&profile.user_id)?;
        let email = if profile.user_email.trim().is_empty() {
            format!("{user_id}@example.com")
        } else {
            fit(profile.user_email.trim(), 100)
        };
        let name = fit(&profile.user_name, 50);
        let slug = {
            let base = Slug::get_slug(
                if profile.user_name.trim().is_empty() {
                    &email
                } else {
                    &profile.user_name
                },
                Some(100),
            );
            if base.is_empty() {
                user_id.to_string()
            } else {
                base
            }
        };
        let timezone = profile
            .timezone
            .as_deref()
            .map(str::trim)
            .filter(|tz| !tz.is_empty())
            .map(|tz| fit(tz, 100));

        let mut tx = self.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "User" ("_id", "name", "email", "slug", "timezone", "version",
                   "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, NULLIF($2, ''), $3, $4, $5, 1, '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET
                   "name" = COALESCE(NULLIF(EXCLUDED."name", ''), "User"."name"),
                   "email" = EXCLUDED."email",
                   "timezone" = EXCLUDED."timezone",
                   "deletedAt" = NULL,
                   "version" = "User"."version" + 1, "updatedAt" = now()"#
        )))
        .bind(user_id)
        .bind(&name)
        .bind(&email)
        .bind(&slug)
        .bind(&timezone)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;

        // Ensure accepted TeamMember rows in this project.
        if profile.team_ids.is_empty() {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "TeamMember" ("_id", "projectId", "userId",
                       "hasAcceptedInvitation", "invitationAcceptedAt", "version",
                       "createdByActorType", "createdAt", "updatedAt")
                   SELECT gen_random_uuid(), $1, $2, true, now(), 1, '{SYSTEM_ACTOR}', now(), now()
                   WHERE NOT EXISTS (
                       SELECT 1 FROM "TeamMember" m
                       WHERE m."projectId" = $1 AND m."userId" = $2
                         AND m."hasAcceptedInvitation" = true AND m."deletedAt" IS NULL
                   )"#
            )))
            .bind(project_id)
            .bind(user_id)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        } else {
            let team_ids = ids_to_write(&profile.team_ids)?;
            for team_id in team_ids {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "TeamMember" ("_id", "teamId", "projectId", "userId",
                           "hasAcceptedInvitation", "invitationAcceptedAt", "version",
                           "createdByActorType", "createdAt", "updatedAt")
                       SELECT gen_random_uuid(), $1, $2, $3, true, now(), 1, '{SYSTEM_ACTOR}', now(), now()
                       WHERE NOT EXISTS (
                           SELECT 1 FROM "TeamMember" m
                           WHERE m."teamId" = $1 AND m."projectId" = $2 AND m."userId" = $3
                             AND m."deletedAt" IS NULL
                       )"#
                )))
                .bind(team_id)
                .bind(project_id)
                .bind(user_id)
                .execute(&mut *tx)
                .await
                .map_err(failed)?;
                sqlx::query(
                    r#"UPDATE "TeamMember"
                       SET "hasAcceptedInvitation" = true,
                           "invitationAcceptedAt" = COALESCE("invitationAcceptedAt", now()),
                           "version" = "version" + 1, "updatedAt" = now()
                       WHERE "teamId" = $1 AND "projectId" = $2 AND "userId" = $3
                         AND "deletedAt" IS NULL AND NOT "hasAcceptedInvitation""#,
                )
                .bind(team_id)
                .bind(project_id)
                .bind(user_id)
                .execute(&mut *tx)
                .await
                .map_err(failed)?;
            }
        }

        // Upsert personal notification method rows (preserving raw stored identifiers if
        // the incoming profile carries an already-masked value containing "•••").
        let mut first_method: Option<(&'static str, Uuid)> = None;
        for method in &profile.methods {
            let method_id = id_to_write(&method.method_id)?;
            let table = method_table(&method.method_type).ok_or_else(|| {
                DomainError::BadData(format!(
                    "Unsupported readiness method type: {}",
                    method.method_type
                ))
            })?;
            if first_method.is_none() {
                first_method = Some((table.column, method_id));
            }
            let raw_ident = method.masked_identifier.trim();
            let is_masked = raw_ident.contains(IDENTIFIER_MASK);
            upsert_readiness_method(
                &mut tx,
                table,
                project_id,
                user_id,
                method_id,
                raw_ident,
                is_masked,
                method.is_verified,
                method.is_added_by_admin,
            )
            .await?;
        }

        // Upsert coverage cells as UserNotificationRule rows where requested.
        for cell in &profile.coverage {
            if !cell.has_rule && !cell.is_opt_out {
                continue;
            }
            let severity_id = optional_id(cell.severity_id.as_deref())?;
            let is_incident = cell.rule_type.to_ascii_lowercase().contains("incident");
            let (inc_sev, alert_sev) = if is_incident {
                (severity_id, None)
            } else {
                (None, severity_id)
            };
            let existing: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id" FROM "UserNotificationRule"
                   WHERE "projectId" = $1 AND "userId" = $2 AND "ruleType" = $3
                     AND "incidentSeverityId" IS NOT DISTINCT FROM $4
                     AND "alertSeverityId" IS NOT DISTINCT FROM $5
                     AND COALESCE("isOptOut", false) = $6
                     AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(project_id)
            .bind(user_id)
            .bind(fit(&cell.rule_type, 100))
            .bind(inc_sev)
            .bind(alert_sev)
            .bind(cell.is_opt_out)
            .fetch_optional(&mut *tx)
            .await
            .map_err(failed)?;
            if existing.is_none() {
                if cell.is_opt_out {
                    sqlx::query(sqlx::AssertSqlSafe(format!(
                        r#"INSERT INTO "UserNotificationRule" ("_id", "projectId", "userId",
                               "ruleType", "notifyAfterMinutes", "incidentSeverityId",
                               "alertSeverityId", "isOptOut", "version", "createdByActorType",
                               "createdAt", "updatedAt")
                           VALUES (gen_random_uuid(), $1, $2, $3, 0, $4, $5, true, 1,
                               '{SYSTEM_ACTOR}', now(), now())"#
                    )))
                    .bind(project_id)
                    .bind(user_id)
                    .bind(fit(&cell.rule_type, 100))
                    .bind(inc_sev)
                    .bind(alert_sev)
                    .execute(&mut *tx)
                    .await
                    .map_err(failed)?;
                } else if let Some((col, mid)) = first_method {
                    sqlx::query(sqlx::AssertSqlSafe(format!(
                        r#"INSERT INTO "UserNotificationRule" ("_id", "projectId", "userId",
                               "ruleType", "notifyAfterMinutes", "incidentSeverityId",
                               "alertSeverityId", "isOptOut", "{col}", "version",
                               "createdByActorType", "createdAt", "updatedAt")
                           VALUES (gen_random_uuid(), $1, $2, $3, 0, $4, $5, false, $6, 1,
                               '{SYSTEM_ACTOR}', now(), now())"#
                    )))
                    .bind(project_id)
                    .bind(user_id)
                    .bind(fit(&cell.rule_type, 100))
                    .bind(inc_sev)
                    .bind(alert_sev)
                    .bind(mid)
                    .execute(&mut *tx)
                    .await
                    .map_err(failed)?;
                } else {
                    sqlx::query(sqlx::AssertSqlSafe(format!(
                        r#"INSERT INTO "UserNotificationRule" ("_id", "projectId", "userId",
                               "ruleType", "notifyAfterMinutes", "incidentSeverityId",
                               "alertSeverityId", "isOptOut", "version", "createdByActorType",
                               "createdAt", "updatedAt")
                           VALUES (gen_random_uuid(), $1, $2, $3, 0, $4, $5, false, 1,
                               '{SYSTEM_ACTOR}', now(), now())"#
                    )))
                    .bind(project_id)
                    .bind(user_id)
                    .bind(fit(&cell.rule_type, 100))
                    .bind(inc_sev)
                    .bind(alert_sev)
                    .execute(&mut *tx)
                    .await
                    .map_err(failed)?;
                }
            }
        }

        tx.commit().await.map_err(failed)?;

        if let Some(sent_at) = profile.last_setup_reminder_sent_at {
            self.setup_reminders
                .write()
                .insert((project_id, user_id), sent_at);
        }
        Ok(())
    }

    /// The project's default ladder (`Project.defaultPagingLadder`, `readPagingLadderDefault`):
    /// each step a channel and a wait.
    async fn get_default_paging_ladder(
        &self,
        project_id: &str,
    ) -> Result<Vec<PagingLadderStep>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let stored: Option<Option<Value>> = sqlx::query_scalar(
            r#"SELECT "defaultPagingLadder" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let steps = stored.flatten();
        Ok(steps
            .as_ref()
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|step| {
                let channel = step.get("channel")?.as_str()?;
                let wait = step.get("notifyAfterMinutes")?.as_u64()?;
                method_table(channel)?;
                Some(PagingLadderStep {
                    start_after_minutes: u32::try_from(wait).ok()?,
                    method_type: channel.to_string(),
                    method_id: None,
                })
            })
            .collect())
    }

    async fn set_default_paging_ladder(
        &self,
        project_id: &str,
        steps: Vec<PagingLadderStep>,
    ) -> Result<(), DomainError> {
        let stored: Vec<Value> = steps
            .iter()
            .map(|step| {
                let channel = method_table(&step.method_type)
                    .map_or(step.method_type.as_str(), |table| table.channel);
                json!({"channel": channel, "notifyAfterMinutes": step.start_after_minutes})
            })
            .collect();
        let stored = Some(Value::Array(stored))
            .filter(|steps| steps.as_array().is_some_and(|s| !s.is_empty()));
        sqlx::query(
            r#"UPDATE "Project" SET "defaultPagingLadder" = $2, "updatedAt" = now(),
                   "version" = "version" + 1 WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id_to_write(project_id)?)
        .bind(stored)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    /// A person's ladder, from their rules of the ladder's four kinds (`PagingLadderService`):
    /// each wait and method once.
    async fn get_user_paging_ladder(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Vec<PagingLadderStep>, DomainError> {
        let (Some(project_id), Some(user_id)) = (uuid_of(project_id), uuid_of(user_id)) else {
            return Ok(Vec::new());
        };
        let columns: Vec<String> = METHOD_TABLES
            .iter()
            .map(|t| {
                format!(
                    r#"WHEN r."{}" IS NOT NULL THEN jsonb_build_array('{}', r."{}")"#,
                    t.column, t.channel, t.column
                )
            })
            .collect();
        let rule_types: Vec<&str> = LADDER_RULE_TYPES.iter().map(|(name, _)| *name).collect();
        let rows: Vec<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT DISTINCT jsonb_build_object('wait', r."notifyAfterMinutes",
                   'method', CASE {} END)
               FROM "UserNotificationRule" r WHERE r."projectId" = $1 AND r."userId" = $2
               AND r."ruleType" = ANY($3) AND r."deletedAt" IS NULL AND NOT r."isOptOut""#,
            columns.join(" ")
        )))
        .bind(project_id)
        .bind(user_id)
        .bind(&rule_types)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let mut paged: BTreeMap<(u32, String), BTreeSet<String>> = BTreeMap::new();
        for row in &rows {
            let step = (|| {
                let method = row.get("method")?.as_array()?;
                Some((
                    u32::try_from(row.get("wait")?.as_u64()?).ok()?,
                    method.first()?.as_str()?.to_string(),
                    method.get(1)?.as_str()?.to_string(),
                ))
            })();
            if let Some((wait, channel, method_id)) = step {
                paged.entry((wait, channel)).or_default().insert(method_id);
            }
        }
        let usable = self.usable_methods(project_id, user_id).await?;
        // A step that pages every method of its channel the person may be paged on is the
        // step that names none, as it was saved.
        let mut steps = Vec::new();
        for ((wait, channel), method_ids) in paged {
            let every = usable
                .get(&channel)
                .is_some_and(|all| !all.is_empty() && all.is_subset(&method_ids));
            if every {
                steps.push(PagingLadderStep {
                    start_after_minutes: wait,
                    method_type: channel,
                    method_id: None,
                });
                continue;
            }
            steps.extend(method_ids.into_iter().map(|method_id| PagingLadderStep {
                start_after_minutes: wait,
                method_type: channel.clone(),
                method_id: Some(method_id),
            }));
        }
        Ok(steps)
    }

    /// Saves a person's ladder as their rules of the ladder's four kinds, for each severity of
    /// the project: one rule per step and method. A step that names no method pages each
    /// method of its channel the person may be paged on (verified, where the channel is
    /// verified), as a ladder from the project's default does; a channel they have none of
    /// is left out (`PagingLadderFromDefault.leftOutChannels`).
    async fn set_user_paging_ladder(
        &self,
        project_id: &str,
        user_id: &str,
        steps: Vec<PagingLadderStep>,
    ) -> Result<(), DomainError> {
        let rich: Vec<PagingLadderSaveStep> = steps
            .into_iter()
            .map(|step| PagingLadderSaveStep {
                start_after_minutes: step.start_after_minutes,
                method_type: step.method_type,
                method_id: step.method_id,
                push_notification_level: None,
                repeat_every_minutes: None,
            })
            .collect();
        self.apply_user_paging_ladder(project_id, user_id, &rich, &[])
            .await?;
        Ok(())
    }

    async fn apply_user_paging_ladder(
        &self,
        project_id: &str,
        user_id: &str,
        steps: &[PagingLadderSaveStep],
        keep_cards: &[PagingLadderKeepCard],
    ) -> Result<PagingLadderSaveResult, DomainError> {
        let project_id = id_to_write(project_id)?;
        let user_id = id_to_write(user_id)?;
        let kept_set: HashSet<(String, String)> = keep_cards
            .iter()
            .map(|c| (c.rule_type.clone(), c.severity_id.to_lowercase()))
            .collect();
        let mut tx = self.begin().await?;
        let mut deleted_count = 0usize;
        let mut created_count = 0usize;
        let mut unchanged_count = 0usize;

        // Collect active (non-archived) severities per table once so archived severities stay untouched.
        let active_incident_sevs: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "IncidentSeverity"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND COALESCE("isArchived", FALSE) = FALSE"#,
        )
        .bind(project_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(failed)?;
        let active_alert_sevs: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "AlertSeverity"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND COALESCE("isArchived", FALSE) = FALSE"#,
        )
        .bind(project_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(failed)?;

        // Resolve usable methods for every step before mutating so invalid methods fail cleanly.
        let mut resolved_steps: Vec<(&MethodTable, Vec<Uuid>, &PagingLadderSaveStep)> =
            Vec::with_capacity(steps.len());
        for step in steps {
            let table = method_table(&step.method_type).ok_or_else(|| {
                DomainError::BadData(format!(
                    "{} is not a way OneUptime pages.",
                    step.method_type
                ))
            })?;
            let methods: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT u.id::uuid FROM ({}) u WHERE $3::uuid IS NULL OR u.id::uuid = $3
                   ORDER BY u.id"#,
                table.usable()
            )))
            .bind(project_id)
            .bind(user_id)
            .bind(optional_id(step.method_id.as_deref())?)
            .fetch_all(&mut *tx)
            .await
            .map_err(failed)?;
            resolved_steps.push((table, methods, step));
        }

        for (rule_type, is_incident) in LADDER_RULE_TYPES {
            let (sev_ids, severity_column) = if is_incident {
                (&active_incident_sevs, "incidentSeverityId")
            } else {
                (&active_alert_sevs, "alertSeverityId")
            };
            for &sev_id in sev_ids {
                if kept_set.contains(&(rule_type.to_string(), sev_id.to_string().to_lowercase())) {
                    unchanged_count = unchanged_count.saturating_add(1);
                    continue;
                }
                let del = sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"DELETE FROM "UserNotificationRule"
                       WHERE "projectId" = $1 AND "userId" = $2
                         AND "ruleType" = $3 AND "{severity_column}" = $4"#
                )))
                .bind(project_id)
                .bind(user_id)
                .bind(rule_type)
                .bind(sev_id)
                .execute(&mut *tx)
                .await
                .map_err(failed)?;
                deleted_count =
                    deleted_count.saturating_add(usize::try_from(del.rows_affected()).unwrap_or(0));

                for (table, methods, step) in &resolved_steps {
                    let is_push = table.channel.eq_ignore_ascii_case("Push");
                    let push_level: &str = if is_push {
                        step.push_notification_level
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or("Critical")
                    } else {
                        "Critical"
                    };
                    let repeat_every: i32 = if is_push {
                        step.repeat_every_minutes
                            .filter(|&m| m > 0)
                            .and_then(|m| i32::try_from(m).ok())
                            .unwrap_or(0)
                    } else {
                        0
                    };
                    for &method in methods {
                        sqlx::query(sqlx::AssertSqlSafe(format!(
                            r#"INSERT INTO "UserNotificationRule" (
                                   "_id", "projectId", "userId", "ruleType",
                                   "notifyAfterMinutes", "{severity_column}", "{column}",
                                   "pushNotificationLevel", "repeatEveryMinutes",
                                   "version", "createdByActorType", "createdAt", "updatedAt"
                               )
                               VALUES (
                                   gen_random_uuid(), $1, $2, $3, $4, $5, $6, $7, $8,
                                   1, '{SYSTEM_ACTOR}', now(), now()
                               )"#,
                            column = table.column,
                        )))
                        .bind(project_id)
                        .bind(user_id)
                        .bind(rule_type)
                        .bind(i32::try_from(step.start_after_minutes).unwrap_or(i32::MAX))
                        .bind(sev_id)
                        .bind(method)
                        .bind(push_level)
                        .bind(repeat_every)
                        .execute(&mut *tx)
                        .await
                        .map_err(failed)?;
                        created_count = created_count.saturating_add(1);
                    }
                }
            }
        }
        tx.commit().await.map_err(failed)?;
        Ok(PagingLadderSaveResult {
            created_count,
            updated_count: 0,
            deleted_count,
            unchanged_count,
        })
    }

    async fn upsert_on_call_rule(&self, rule: OnCallRuleRecord) -> Result<(), DomainError> {
        let (rule_table, join_table, fk_col) = on_call_rule_tables(rule.kind);
        let id = id_to_write(&rule.id)?;
        let project_id = id_to_write(&rule.project_id)?;
        let cal_id = optional_id(rule.working_hours_holiday_calendar_id.as_deref())?;
        let policy_ids = ids_to_write(&rule.on_call_duty_policy_ids)?;
        let tz: Tz = rule
            .working_hours_timezone
            .as_deref()
            .and_then(|z| z.trim().parse::<Tz>().ok())
            .unwrap_or(ou_tz::UTC);
        let working_hours_val = rule
            .working_hours
            .as_ref()
            .map(|rt| restriction_json(rt, tz));
        let ai_hold = rule
            .ai_hold_time_in_minutes
            .and_then(|v| i32::try_from(v).ok());

        let mut tx = self.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{rule_table}" (
                   "_id", "projectId", "name", "isEnabled", "whenToPage", "pageAs",
                   "workingHours", "workingHoursTimezone", "workingHoursHolidayCalendarId",
                   "aiHoldTimeInMinutes", "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, $5, 'Responder', $6, $7, $8, $9, 1, '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET
                   "name" = EXCLUDED."name",
                   "isEnabled" = EXCLUDED."isEnabled",
                   "whenToPage" = EXCLUDED."whenToPage",
                   "workingHours" = EXCLUDED."workingHours",
                   "workingHoursTimezone" = EXCLUDED."workingHoursTimezone",
                   "workingHoursHolidayCalendarId" = EXCLUDED."workingHoursHolidayCalendarId",
                   "aiHoldTimeInMinutes" = EXCLUDED."aiHoldTimeInMinutes",
                   "version" = "{rule_table}"."version" + 1,
                   "updatedAt" = now()"#
        )))
        .bind(id)
        .bind(project_id)
        .bind(fit(&rule.name, 100))
        .bind(rule.is_enabled)
        .bind(when_to_page_str(rule.when_to_page))
        .bind(working_hours_val)
        .bind(&rule.working_hours_timezone)
        .bind(cal_id)
        .bind(ai_hold)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;

        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"DELETE FROM "{join_table}" WHERE "{fk_col}" = $1"#
        )))
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;

        for pid in policy_ids {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "{join_table}" ("{fk_col}", "onCallDutyPolicyId")
                   VALUES ($1, $2) ON CONFLICT DO NOTHING"#
            )))
            .bind(id)
            .bind(pid)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        }

        tx.commit().await.map_err(failed)?;
        Ok(())
    }

    async fn list_on_call_rules(
        &self,
        project_id: &str,
        kind: OnCallRuleKind,
    ) -> Result<Vec<OnCallRuleRecord>, DomainError> {
        let Some(project_uuid) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let (rule_table, join_table, fk_col) = on_call_rule_tables(kind);
        let sql = format!(
            r#"SELECT jsonb_build_object(
                   'id', r."_id",
                   'projectId', r."projectId",
                   'name', r."name",
                   'isEnabled', r."isEnabled",
                   'whenToPage', r."whenToPage",
                   'workingHours', r."workingHours",
                   'workingHoursTimezone', r."workingHoursTimezone",
                   'workingHoursHolidayCalendarId', r."workingHoursHolidayCalendarId",
                   'aiHoldTimeInMinutes', r."aiHoldTimeInMinutes",
                   'onCallDutyPolicyIds', COALESCE((
                       SELECT jsonb_agg(j."onCallDutyPolicyId" ORDER BY j."onCallDutyPolicyId")
                       FROM "{join_table}" j
                       WHERE j."{fk_col}" = r."_id"
                   ), '[]'::jsonb)
               )
               FROM "{rule_table}" r
               WHERE r."projectId" = $1 AND r."deletedAt" IS NULL
               ORDER BY r."name", r."_id""#
        );
        let rows: Vec<OnCallRuleRow> = decode_all(self.all(&sql, project_uuid).await?)?;
        Ok(rows
            .into_iter()
            .map(|row| on_call_rule_of(kind, row))
            .collect())
    }

    async fn list_on_call_rules_for_policy(
        &self,
        project_id: &str,
        kind: OnCallRuleKind,
        policy_id: &str,
    ) -> Result<Vec<OnCallRuleRecord>, DomainError> {
        let (Some(project_uuid), Some(policy_uuid)) = (uuid_of(project_id), uuid_of(policy_id))
        else {
            return Ok(Vec::new());
        };
        let (rule_table, join_table, fk_col) = on_call_rule_tables(kind);
        let sql = format!(
            r#"SELECT jsonb_build_object(
                   'id', r."_id",
                   'projectId', r."projectId",
                   'name', r."name",
                   'isEnabled', r."isEnabled",
                   'whenToPage', r."whenToPage",
                   'workingHours', r."workingHours",
                   'workingHoursTimezone', r."workingHoursTimezone",
                   'workingHoursHolidayCalendarId', r."workingHoursHolidayCalendarId",
                   'aiHoldTimeInMinutes', r."aiHoldTimeInMinutes",
                   'onCallDutyPolicyIds', COALESCE((
                       SELECT jsonb_agg(j."onCallDutyPolicyId" ORDER BY j."onCallDutyPolicyId")
                       FROM "{join_table}" j
                       WHERE j."{fk_col}" = r."_id"
                   ), '[]'::jsonb)
               )
               FROM "{rule_table}" r
               WHERE r."projectId" = $1
                 AND r."deletedAt" IS NULL
                 AND r."isEnabled" = TRUE
                 AND EXISTS (
                     SELECT 1 FROM "{join_table}" j
                     WHERE j."{fk_col}" = r."_id" AND j."onCallDutyPolicyId" = $2
                 )
               ORDER BY r."name", r."_id""#
        );
        let raw: Vec<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project_uuid)
            .bind(policy_uuid)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
        let rows: Vec<OnCallRuleRow> = decode_all(raw)?;
        Ok(rows
            .into_iter()
            .map(|row| on_call_rule_of(kind, row))
            .collect())
    }

    async fn get_holiday_calendar(
        &self,
        calendar_id: &str,
    ) -> Result<Option<HolidayCalendarRecord>, DomainError> {
        let Some(id) = uuid_of(calendar_id) else {
            return Ok(None);
        };
        let row = self
            .one(
                r#"SELECT jsonb_build_object('id', c."_id", 'projectId', c."projectId", 'name', c."name",
                       'calendarUrl', c."calendarUrl", 'calendarHost', c."calendarHost",
                       'lastReadAt', c."lastReadAt", 'lastReadAttemptAt', c."lastReadAttemptAt",
                       'lastReadError', c."lastReadError", 'lastReadHttpStatus', c."lastReadHttpStatus",
                       'nextReadAt', c."nextReadAt",
                       'holidays', COALESCE((SELECT jsonb_agg(jsonb_build_object('name', h."name",
                           'startsOn', h."startsOn", 'endsOn', h."endsOn") ORDER BY h."startsOn", h."_id")
                           FROM "Holiday" h WHERE h."holidayCalendarId" = c."_id" AND h."deletedAt" IS NULL), '[]'::jsonb))
                   FROM "HolidayCalendar" c WHERE c."_id" = $1 AND c."deletedAt" IS NULL"#,
                id,
            )
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let row: CalendarRow = decode(row)?;
        Ok(Some(HolidayCalendarRecord {
            id: row.id,
            project_id: row.project_id,
            name: row.name,
            calendar_url: super::decrypted(
                row.calendar_url,
                &self.encryption_secret,
                self.previous_encryption_secret.as_deref(),
            ),
            calendar_host: row.calendar_host,
            holidays: row.holidays.into_iter().filter_map(holiday_of).collect(),
            last_read_at: row.last_read_at,
            last_read_attempt_at: row.last_read_attempt_at,
            last_read_error: row.last_read_error,
            last_read_http_status: row.last_read_http_status,
            next_read_at: row.next_read_at,
        }))
    }

    /// Writes the calendar, its link encrypted, and its holidays as days: those it no
    /// longer has are deleted; each new one is the link's when the calendar has a link.
    async fn upsert_holiday_calendar(
        &self,
        calendar: HolidayCalendarRecord,
    ) -> Result<(), DomainError> {
        let id = id_to_write(&calendar.id)?;
        let project_id = id_to_write(&calendar.project_id)?;
        let url = calendar
            .calendar_url
            .as_deref()
            .filter(|url| !url.is_empty())
            .map(|url| ou_crypto::encrypt(url, &self.encryption_secret));
        let mut tx = self.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "HolidayCalendar" ("_id", "projectId", "name", "calendarUrl", "calendarHost",
                   "lastReadAt", "lastReadAttemptAt", "lastReadError", "lastReadHttpStatus",
                   "nextReadAt", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 1, '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
                   "calendarUrl" = EXCLUDED."calendarUrl", "calendarHost" = EXCLUDED."calendarHost",
                   "lastReadAt" = EXCLUDED."lastReadAt", "lastReadAttemptAt" = EXCLUDED."lastReadAttemptAt",
                   "lastReadError" = EXCLUDED."lastReadError",
                   "lastReadHttpStatus" = EXCLUDED."lastReadHttpStatus",
                   "nextReadAt" = EXCLUDED."nextReadAt",
                   "version" = "HolidayCalendar"."version" + 1, "updatedAt" = now()"#
        )))
        .bind(id)
        .bind(project_id)
        .bind(fit(&calendar.name, 100))
        .bind(url)
        .bind(&calendar.calendar_host)
        .bind(calendar.last_read_at)
        .bind(calendar.last_read_attempt_at)
        .bind(calendar.last_read_error.as_deref().map(|e| fit(e, 500)))
        .bind(calendar.last_read_http_status.map(i32::from))
        .bind(calendar.next_read_at)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        let days: Vec<(String, String, String)> = calendar
            .holidays
            .iter()
            .map(|holiday| {
                let (starts, ends) = holiday_days(holiday);
                (holiday.name.clone().unwrap_or_default(), starts, ends)
            })
            .collect();
        let names: Vec<String> = days.iter().map(|d| d.0.clone()).collect();
        let starts: Vec<String> = days.iter().map(|d| d.1.clone()).collect();
        let ends: Vec<String> = days.iter().map(|d| d.2.clone()).collect();
        sqlx::query(
            r#"DELETE FROM "Holiday" h
               WHERE h."holidayCalendarId" = $1
                 AND h."isFromCalendarLink" = TRUE
                 AND NOT EXISTS (
                   SELECT 1 FROM unnest($2::text[], $3::text[], $4::text[]) AS x(name, starts, ends)
                   WHERE x.name = h."name" AND x.starts = h."startsOn" AND x.ends = h."endsOn")"#,
        )
        .bind(id)
        .bind(&names)
        .bind(&starts)
        .bind(&ends)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "Holiday" ("_id", "projectId", "holidayCalendarId", "name", "startsOn",
                   "endsOn", "isFromCalendarLink", "version", "createdByActorType", "createdAt", "updatedAt")
               SELECT gen_random_uuid(), $2, $1, x.name, x.starts, x.ends, $5, 1, '{SYSTEM_ACTOR}', now(), now()
               FROM unnest($3::text[], $4::text[], $6::text[]) AS x(name, starts, ends)
               WHERE NOT EXISTS (SELECT 1 FROM "Holiday" h WHERE h."holidayCalendarId" = $1
                   AND h."name" = x.name AND h."startsOn" = x.starts AND h."endsOn" = x.ends
                   AND h."deletedAt" IS NULL)"#
        )))
        .bind(id)
        .bind(project_id)
        .bind(&names)
        .bind(&starts)
        .bind(calendar.calendar_url.as_deref().is_some_and(|url| !url.is_empty()))
        .bind(&ends)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        tx.commit().await.map_err(failed)
    }

    /// The monitor's last fire drill: Node keeps a drill on the runs it started
    /// (`testPageFireDrillId`, `testPageFireDrillMonitorId`, `testPageFireDrillFailure`), as
    /// `OnCallFireDrillHistoryService` reads it.
    async fn get_last_fire_drill(
        &self,
        project_id: &str,
        monitor_id: &str,
    ) -> Result<Option<FireDrillRecord>, DomainError> {
        let (Some(project_id), Some(monitor_id)) = (uuid_of(project_id), uuid_of(monitor_id))
        else {
            return Ok(None);
        };
        let row: Option<Value> = sqlx::query_scalar(
            r#"SELECT jsonb_build_object('id', e."testPageFireDrillId", 'projectId', MIN(e."projectId"::text),
                   'monitorId', MIN(e."testPageFireDrillMonitorId"::text),
                   'eventKey', COALESCE(MIN(e."testPageFireDrillFailure"->>'eventKey'), ''),
                   'startedByUserId', COALESCE(MIN(e."createdByUserId"::text), ''),
                   'startedAt', MIN(e."createdAt"),
                   'executionLogIds', jsonb_agg(e."_id" ORDER BY e."createdAt", e."_id"))
               FROM "OnCallDutyPolicyExecutionLog" e WHERE e."projectId" = $1
               AND e."testPageFireDrillMonitorId" = $2 AND e."testPageFireDrillId" IS NOT NULL
               AND e."deletedAt" IS NULL
               GROUP BY e."testPageFireDrillId" ORDER BY MIN(e."createdAt") DESC LIMIT 1"#,
        )
        .bind(project_id)
        .bind(monitor_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        row.map(decode).transpose()
    }

    /// Marks the drill's runs as its own. A drill that started no run is kept nowhere: Node
    /// keeps a drill only on its runs.
    async fn add_fire_drill(&self, drill: FireDrillRecord) -> Result<(), DomainError> {
        let runs = ids_to_write(&drill.execution_log_ids)?;
        sqlx::query(
            r#"UPDATE "OnCallDutyPolicyExecutionLog" SET "testPageFireDrillId" = $2,
                   "testPageFireDrillMonitorId" = $3,
                   "testPageFireDrillFailure" = jsonb_build_object('eventKey', $4::text),
                   "createdByUserId" = COALESCE("createdByUserId", $5), "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
        )
        .bind(&runs)
        .bind(id_to_write(&drill.id)?)
        .bind(id_to_write(&drill.monitor_id)?)
        .bind(&drill.event_key)
        .bind(optional_id(Some(&drill.started_by_user_id))?)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn get_execution_log(
        &self,
        execution_log_id: &str,
    ) -> Result<Option<ExecutionLogRecord>, DomainError> {
        let Some(id) = uuid_of(execution_log_id) else {
            return Ok(None);
        };
        Ok(self
            .execution_logs(r#"e."_id" = $1"#, id)
            .await?
            .into_iter()
            .next())
    }

    async fn list_execution_logs(
        &self,
        project_id: &str,
    ) -> Result<Vec<ExecutionLogRecord>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        self.execution_logs(r#"e."projectId" = $1"#, id).await
    }

    /// Writes the run as Node keeps it: the record it was started for (a test page stands in
    /// for an incident: `testPageRecordKind`), its repeats counted from one
    /// (`onCallPolicyExecutionRepeatCount`), when a run held for working hours starts
    /// paging (`pagingStartsAt`), and the workflow whose step started it - written once, as
    /// the run is created (`onCreatePermitted`).
    ///
    /// The status it had is read in the same statement, so the record's feed hears once of a
    /// run that waited starting to page, and of how a run ended (`onUpdateSuccess`).
    async fn upsert_execution_log(&self, log: ExecutionLogRecord) -> Result<(), DomainError> {
        let is_test_page = log.is_test_page || log.record_kind == TriggeredRecordKind::TestPage;
        let triggered = triggered_by_column(log.record_kind).filter(|_| !is_test_page);
        let (column, value) = match triggered {
            Some(column) => (format!(r#", "{column}""#), ", $18".to_string()),
            None => (String::new(), String::new()),
        };
        let sql = format!(
            r#"WITH "before" AS (
                   SELECT "status" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1
               )
               INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "projectId", "onCallDutyPolicyId",
                   "status", "statusMessage", "userNotificationEventType",
                   "lastExecutedEscalationRuleOrder", "lastExecutedEscalationRuleId",
                   "lastEscalationRuleExecutedAt", "executeNextEscalationRuleInMinutes",
                   "onCallPolicyExecutionRepeatCount", "pagingStartsAt", "acknowledgedByUserId",
                   "acknowledgedAt", "createdAt", "testPageRecordKind", "pageMessage",
                   "createdByUserId", "testPageWalksEscalation", "isObserverPage",
                   "triggeredByWorkflowId", "triggeredByWorkflowName",
                   "version", "createdByActorType", "updatedAt"{column})
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
                   $19, $20, $21, $22, $23, 1, '{SYSTEM_ACTOR}', now(){value})
               ON CONFLICT ("_id") DO UPDATE SET
                   "status" = CASE
                       WHEN "OnCallDutyPolicyExecutionLog"."acknowledgedAt" IS NOT NULL THEN "OnCallDutyPolicyExecutionLog"."status"
                       ELSE EXCLUDED."status"
                   END,
                   "onCallDutyPolicyId" = EXCLUDED."onCallDutyPolicyId",
                   "statusMessage" = CASE
                       WHEN "OnCallDutyPolicyExecutionLog"."acknowledgedAt" IS NOT NULL THEN "OnCallDutyPolicyExecutionLog"."statusMessage"
                       ELSE EXCLUDED."statusMessage"
                   END,
                   "lastExecutedEscalationRuleOrder" = EXCLUDED."lastExecutedEscalationRuleOrder",
                   "lastExecutedEscalationRuleId" = EXCLUDED."lastExecutedEscalationRuleId",
                   "lastEscalationRuleExecutedAt" = EXCLUDED."lastEscalationRuleExecutedAt",
                   "executeNextEscalationRuleInMinutes" = EXCLUDED."executeNextEscalationRuleInMinutes",
                   "onCallPolicyExecutionRepeatCount" = EXCLUDED."onCallPolicyExecutionRepeatCount",
                   "pagingStartsAt" = EXCLUDED."pagingStartsAt",
                   "acknowledgedByUserId" = COALESCE("OnCallDutyPolicyExecutionLog"."acknowledgedByUserId", EXCLUDED."acknowledgedByUserId"),
                   "acknowledgedAt" = COALESCE("OnCallDutyPolicyExecutionLog"."acknowledgedAt", EXCLUDED."acknowledgedAt"),
                   "createdByUserId" = EXCLUDED."createdByUserId",
                   "testPageWalksEscalation" = EXCLUDED."testPageWalksEscalation",
                   "isObserverPage" = EXCLUDED."isObserverPage",
                   "version" = "OnCallDutyPolicyExecutionLog"."version" + 1, "updatedAt" = now()
               RETURNING "status", (SELECT "status" FROM "before") AS "statusBefore""#
        );
        let query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id_to_write(&log.id)?)
            .bind(id_to_write(&log.project_id)?)
            .bind(optional_id(Some(&log.on_call_duty_policy_id))?)
            .bind(status_text(log.status)?)
            .bind(fit(&log.status_message, 500))
            .bind(event_type_of(if is_test_page {
                TriggeredRecordKind::TestPage
            } else {
                log.record_kind
            }))
            .bind(log.last_executed_escalation_rule_order)
            .bind(optional_id(
                log.last_executed_escalation_rule_id.as_deref(),
            )?)
            .bind(log.last_escalation_rule_executed_at)
            .bind(i32::try_from(log.execute_next_escalation_rule_in_minutes).unwrap_or(i32::MAX))
            .bind(i32::try_from(log.executed_policy_repeats.saturating_add(1)).unwrap_or(i32::MAX))
            .bind(log.wait_until)
            .bind(optional_id(log.acknowledged_by_user_id.as_deref())?)
            .bind(log.acknowledged_at)
            .bind(log.created_at)
            .bind(is_test_page.then_some("Incident"))
            .bind(is_test_page.then(|| fit(&log.trigger_title, 500)))
            .bind(optional_id(Some(&log.record_id))?)
            .bind(optional_id(log.started_by_user_id.as_deref())?)
            .bind(log.walks_escalation)
            .bind(log.is_observer_page)
            .bind(optional_id(log.triggered_by_workflow_id.as_deref())?)
            .bind(
                log.triggered_by_workflow_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(|name| fit(name, 100)),
            );
        let written = query.fetch_one(&self.pool).await.map_err(failed)?;
        let status_before = written
            .try_get::<Option<String>, _>("statusBefore")
            .ok()
            .flatten();
        let status_now = written
            .try_get::<Option<String>, _>("status")
            .ok()
            .flatten();
        if status_before.is_none()
            && !is_test_page
            && !log.on_call_duty_policy_id.trim().is_empty()
            && log.status != OnCallDutyPolicyStatus::Error
        {
            self.milestones().reach_in_background(
                log.project_id.clone(),
                ActivationMilestone::FirstOnCallPolicyExecuted,
                None,
            );
        }
        if is_test_page && log.acknowledged_at.is_some() {
            self.milestones().reach_in_background(
                log.project_id.clone(),
                ActivationMilestone::FirstTestPageAcknowledged,
                log.acknowledged_at,
            );
        }
        if let (Some(feed), Some(id)) = (&self.paging_feed, uuid_of(&log.id)) {
            feed.run_status_written(id, status_before.as_deref(), status_now.as_deref())
                .await;
        }
        Ok(())
    }

    async fn tell_run_feed(&self, run_id: &str, news: RunFeedNews) {
        if let (Some(feed), Some(id)) = (&self.paging_feed, uuid_of(run_id)) {
            feed.tell_run(id, news).await;
        }
    }

    async fn recover_pending_initial_feed_entry(
        &self,
        run_id: &str,
        pending: &crate::policy_runs::in_flight::StartedFeedPending,
    ) {
        if let (Some(feed), Some(id)) = (&self.paging_feed, uuid_of(run_id)) {
            feed.recover_pending_initial_feed_entry(id, pending).await;
        }
    }

    async fn recover_started_feed_entry_for_escalation(&self, run_id: &str) {
        if let (Some(feed), Some(id)) = (&self.paging_feed, uuid_of(run_id)) {
            feed.recover_started_feed_entry_for_escalation(id).await;
        }
    }

    /// `claimEscalationAdvance`: one statement takes the run's next step, so of two workers
    /// only one advances it.
    async fn claim_escalation_advance(
        &self,
        execution_log_id: &str,
        expected_last_executed_at: Option<DateTime<Utc>>,
        new_last_executed_at: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        let Some(id) = uuid_of(execution_log_id) else {
            return Ok(false);
        };
        let done = sqlx::query(
            r#"UPDATE "OnCallDutyPolicyExecutionLog" SET "lastEscalationRuleExecutedAt" = $3,
                   "updatedAt" = now(), "version" = "version" + 1
               WHERE "_id" = $1 AND "status" = 'Executing' AND "deletedAt" IS NULL
               AND "lastEscalationRuleExecutedAt" IS NOT DISTINCT FROM $2"#,
        )
        .bind(id)
        .bind(expected_last_executed_at)
        .bind(new_last_executed_at)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(done.rows_affected() > 0)
    }

    async fn give_back_escalation_advance(
        &self,
        execution_log_id: &str,
        claimed_at: DateTime<Utc>,
        previous_last_executed_at: Option<DateTime<Utc>>,
    ) -> Result<bool, DomainError> {
        let Some(id) = uuid_of(execution_log_id) else {
            return Ok(false);
        };
        let done = sqlx::query(
            r#"UPDATE "OnCallDutyPolicyExecutionLog" SET "lastEscalationRuleExecutedAt" = $3,
                   "updatedAt" = now(), "version" = "version" + 1
               WHERE "_id" = $1 AND "lastEscalationRuleExecutedAt" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(claimed_at)
        .bind(previous_last_executed_at)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(done.rows_affected() > 0)
    }

    /// Adds a line to the run's timeline, naming the run's record and event, as each of
    /// Node's lines does, and the team, schedule and override that sent the page to its
    /// person, when one did - each only while it is there. A skipped level is a line whose
    /// status is `Skipped`.
    async fn add_execution_log_timeline(
        &self,
        row: ExecutionLogTimelineRecord,
    ) -> Result<(), DomainError> {
        let rule_name = row.escalation_rule_id.as_deref().and_then(uuid_of);
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "projectId",
                   "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId",
                   "onCallDutyPolicyEscalationRuleId", "escalationRuleOrder", "escalationRuleName",
                   "alertSentToUserId", "status", "statusMessage", "userNotificationEventType",
                   "triggeredByIncidentId", "triggeredByAlertId", "triggeredByIncidentEpisodeId",
                   "triggeredByAlertEpisodeId", "userBelongsToTeamId", "onCallDutyScheduleId",
                   "overridedByUserId", "version", "createdByActorType", "createdAt", "updatedAt")
               SELECT $1, $2, $3, e."_id", (SELECT r."_id" FROM "OnCallDutyPolicyEscalationRule" r WHERE r."_id" = $5),
                   $6, (SELECT r."name" FROM "OnCallDutyPolicyEscalationRule" r WHERE r."_id" = $5),
                   $7, $8, $9, e."userNotificationEventType", e."triggeredByIncidentId",
                   e."triggeredByAlertId", e."triggeredByIncidentEpisodeId", e."triggeredByAlertEpisodeId",
                   (SELECT tm."_id" FROM "Team" tm WHERE tm."_id" = $11),
                   (SELECT s."_id" FROM "OnCallDutyPolicySchedule" s WHERE s."_id" = $12),
                   (SELECT u."_id" FROM "User" u WHERE u."_id" = $13),
                   1, '{SYSTEM_ACTOR}', $10, $10
               FROM "OnCallDutyPolicyExecutionLog" e WHERE e."_id" = $4"#
        )))
        .bind(id_to_write(&row.id)?)
        .bind(id_to_write(&row.project_id)?)
        .bind(optional_id(Some(&row.on_call_duty_policy_id))?)
        .bind(id_to_write(&row.execution_log_id)?)
        .bind(rule_name)
        .bind(row.escalation_rule_order)
        .bind(optional_id(row.alerted_user_id.as_deref())?)
        .bind(fit(if row.is_skipped { "Skipped" } else { &row.status }, 100))
        .bind(fit(&row.status_message, 500))
        .bind(row.created_at)
        .bind(optional_id(row.team_id.as_deref())?)
        .bind(optional_id(row.schedule_id.as_deref())?)
        .bind(optional_id(row.overrided_by_user_id.as_deref())?)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        if let (Some(feed), Some(id)) = (&self.paging_feed, uuid_of(&row.id)) {
            feed.step_created(id).await;
        }
        Ok(())
    }

    async fn set_execution_log_timeline_status(
        &self,
        id: &str,
        status: &str,
        status_message: &str,
    ) -> Result<(), DomainError> {
        let step_id = id_to_write(id)?;
        let before: Option<Option<String>> = sqlx::query_scalar(
            r#"UPDATE "OnCallDutyPolicyExecutionLogTimeline" AS t SET "status" = $2,
                   "statusMessage" = $3, "version" = t."version" + 1, "updatedAt" = now()
               FROM (SELECT "_id", "status" FROM "OnCallDutyPolicyExecutionLogTimeline"
                     WHERE "_id" = $1 FOR UPDATE) AS before
               WHERE t."_id" = before."_id"
               RETURNING before."status""#,
        )
        .bind(step_id)
        .bind(fit(status, 100))
        .bind(fit(status_message, 500))
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        if let (Some(feed), Some(before)) = (&self.paging_feed, before) {
            feed.step_status_written(step_id, Some(before.as_deref().unwrap_or_default()))
                .await;
        }
        Ok(())
    }

    async fn list_execution_log_timelines(
        &self,
        execution_log_id: &str,
    ) -> Result<Vec<ExecutionLogTimelineRecord>, DomainError> {
        let Some(id) = uuid_of(execution_log_id) else {
            return Ok(Vec::new());
        };
        let rows = self
            .all(
                r#"SELECT jsonb_build_object('id', t."_id", 'executionLogId', t."onCallDutyPolicyExecutionLogId",
                       'projectId', t."projectId", 'onCallDutyPolicyId', COALESCE(t."onCallDutyPolicyId"::text, ''),
                       'escalationRuleId', t."onCallDutyPolicyEscalationRuleId",
                       'escalationRuleOrder', t."escalationRuleOrder", 'alertedUserId', t."alertSentToUserId",
                       'teamId', t."userBelongsToTeamId", 'scheduleId', t."onCallDutyScheduleId",
                       'overridedByUserId', t."overridedByUserId",
                       'status', t."status", 'statusMessage', t."statusMessage",
                       'isSkipped', t."status" = 'Skipped', 'createdAt', t."createdAt")
                   FROM "OnCallDutyPolicyExecutionLogTimeline" t
                   WHERE t."onCallDutyPolicyExecutionLogId" = $1 AND t."deletedAt" IS NULL
                   ORDER BY t."createdAt", t.xmin::text::bigint, t."_id""#,
                id,
            )
            .await?;
        decode_all(rows)
    }

    async fn get_user_on_call_log(
        &self,
        id: &str,
    ) -> Result<Option<UserOnCallLogRecord>, DomainError> {
        let Some(id) = uuid_of(id) else {
            return Ok(None);
        };
        Ok(self
            .user_logs(r#"u."_id" = $1"#, id)
            .await?
            .into_iter()
            .next())
    }

    async fn list_user_on_call_logs(
        &self,
        project_id: &str,
    ) -> Result<Vec<UserOnCallLogRecord>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        self.user_logs(r#"u."projectId" = $1"#, id).await
    }

    /// Writes a person's page. Node names, on each page, the line of the run that paged the
    /// person (`onCallDutyPolicyExecutionLogTimelineId`): the run's latest line about them,
    /// whose team, schedule and override the page names too, as Node writes both alike.
    async fn upsert_user_on_call_log(&self, log: UserOnCallLogRecord) -> Result<(), DomainError> {
        let status = status_text(log.status)?;
        let done = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "UserOnCallLog" ("_id", "projectId", "userId", "onCallDutyPolicyId",
                   "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyEscalationRuleId",
                   "onCallDutyPolicyExecutionLogTimelineId", "status", "statusMessage",
                   "userNotificationEventType", "triggeredByIncidentId", "triggeredByAlertId",
                   "triggeredByIncidentEpisodeId", "triggeredByAlertEpisodeId",
                   "mergedIntoUserOnCallLogId", "acknowledgedAt", "acknowledgedByUserId",
                   "userBelongsToTeamId", "onCallDutyScheduleId", "overridedByUserId", "version",
                   "createdByActorType", "createdAt", "updatedAt")
               SELECT $1, $2, $3, e."onCallDutyPolicyId", e."_id",
                   (SELECT r."_id" FROM "OnCallDutyPolicyEscalationRule" r WHERE r."_id" = $5), t."_id",
                   $6, $11, e."userNotificationEventType", e."triggeredByIncidentId", e."triggeredByAlertId",
                   e."triggeredByIncidentEpisodeId", e."triggeredByAlertEpisodeId", $7, $8,
                   CASE WHEN $8::timestamptz IS NOT NULL THEN $3 END,
                   t."userBelongsToTeamId", t."onCallDutyScheduleId", t."overridedByUserId",
                   1, '{SYSTEM_ACTOR}', $9, $10
               FROM "OnCallDutyPolicyExecutionLog" e
               JOIN LATERAL (SELECT l."_id", l."userBelongsToTeamId", l."onCallDutyScheduleId",
                       l."overridedByUserId"
                   FROM "OnCallDutyPolicyExecutionLogTimeline" l
                   WHERE l."onCallDutyPolicyExecutionLogId" = e."_id"
                   AND (l."alertSentToUserId" = $3 OR l."alertSentToUserId" IS NULL)
                   ORDER BY (l."alertSentToUserId" = $3) DESC NULLS LAST, l."createdAt" DESC,
                       l.xmin::text::bigint DESC, l."_id" DESC
                   LIMIT 1) t ON true
               WHERE e."_id" = $4
               ON CONFLICT ("_id") DO UPDATE SET "status" = EXCLUDED."status",
                   "statusMessage" = EXCLUDED."statusMessage",
                   "mergedIntoUserOnCallLogId" = EXCLUDED."mergedIntoUserOnCallLogId",
                   "acknowledgedAt" = EXCLUDED."acknowledgedAt",
                   "acknowledgedByUserId" = EXCLUDED."acknowledgedByUserId",
                   "version" = "UserOnCallLog"."version" + 1, "updatedAt" = EXCLUDED."updatedAt""#
        )))
        .bind(id_to_write(&log.id)?)
        .bind(id_to_write(&log.project_id)?)
        .bind(id_to_write(&log.user_id)?)
        .bind(id_to_write(&log.execution_log_id)?)
        .bind(log.escalation_rule_id.as_deref().and_then(uuid_of))
        .bind(fit(&status, 100))
        .bind(optional_id(log.merged_into_user_on_call_log_id.as_deref())?)
        .bind(log.acknowledged_at.or(log.seen_at))
        .bind(log.created_at)
        .bind(log.updated_at)
        .bind(fit(log.status_message.as_deref().unwrap_or(&status), 500))
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        if done.rows_affected() == 0 {
            return Err(DomainError::BadData(
                "A page is written after the line of its run that pages the person.".to_string(),
            ));
        }
        Ok(())
    }

    async fn get_user_on_call_log_timeline(
        &self,
        id: &str,
    ) -> Result<Option<UserOnCallLogTimelineRecord>, DomainError> {
        let Some(id) = uuid_of(id) else {
            return Ok(None);
        };
        Ok(self
            .user_log_timelines(r#"t."_id" = $1"#, id)
            .await?
            .into_iter()
            .next())
    }

    async fn list_user_on_call_log_timelines(
        &self,
        project_id: &str,
    ) -> Result<Vec<UserOnCallLogTimelineRecord>, DomainError> {
        let Some(id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        self.user_log_timelines(r#"t."projectId" = $1"#, id).await
    }

    /// Writes one notification of a page, naming what its page names (the run, the run's
    /// line, the record, the event), as Node's rows do. Which method it went out on is the
    /// method's own row (`userCallId`...), which this does not name.
    async fn upsert_user_on_call_log_timeline(
        &self,
        row: UserOnCallLogTimelineRecord,
    ) -> Result<(), DomainError> {
        let notification_id = id_to_write(&row.id)?;
        let written: Option<(bool, Option<String>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"WITH "before" AS (SELECT "status" FROM "UserOnCallLogTimeline" WHERE "_id" = $1)
               INSERT INTO "UserOnCallLogTimeline" ("_id", "projectId", "userId", "userNotificationLogId",
                   "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId",
                   "onCallDutyPolicyExecutionLogTimelineId", "onCallDutyPolicyEscalationRuleId",
                   "userNotificationEventType", "triggeredByIncidentId", "triggeredByAlertId",
                   "triggeredByIncidentEpisodeId", "triggeredByAlertEpisodeId", "status",
                   "statusMessage", "isAcknowledged", "acknowledgedAt", "version",
                   "createdByActorType", "createdAt", "updatedAt")
               SELECT $1, $2, $3, u."_id", u."onCallDutyPolicyId", $9,
                   u."onCallDutyPolicyExecutionLogTimelineId", u."onCallDutyPolicyEscalationRuleId",
                   u."userNotificationEventType", u."triggeredByIncidentId", u."triggeredByAlertId",
                   u."triggeredByIncidentEpisodeId", u."triggeredByAlertEpisodeId", $5, $6,
                   $7::timestamptz IS NOT NULL, $7, 1, '{SYSTEM_ACTOR}', $8, $8
               FROM "UserOnCallLog" u WHERE u."_id" = $4
               ON CONFLICT ("_id") DO UPDATE SET "status" = EXCLUDED."status",
                   "statusMessage" = EXCLUDED."statusMessage",
                   "isAcknowledged" = EXCLUDED."isAcknowledged",
                   "acknowledgedAt" = EXCLUDED."acknowledgedAt",
                   "version" = "UserOnCallLogTimeline"."version" + 1, "updatedAt" = now()
               RETURNING (xmax = 0), (SELECT "status" FROM "before")"#
        )))
        .bind(notification_id)
        .bind(id_to_write(&row.project_id)?)
        .bind(id_to_write(&row.user_id)?)
        .bind(id_to_write(&row.user_on_call_log_id)?)
        .bind(fit(&row.status, 100))
        .bind(fit(&row.status_message, 500))
        .bind(row.acknowledged_at)
        .bind(row.created_at)
        .bind(id_to_write(&row.execution_log_id)?)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let Some((is_new, status_before)) = written else {
            return Err(DomainError::BadData(
                "A notification is written after the page it is part of.".to_string(),
            ));
        };
        if is_notification_delivered_status(&row.status) {
            self.milestones().reach_in_background(
                row.project_id.clone(),
                ActivationMilestone::FirstNotificationDelivered,
                None,
            );
        }
        if let Some(feed) = &self.paging_feed {
            if is_new {
                feed.notifications_created(&[notification_id]).await;
            } else {
                feed.notification_status_written(
                    notification_id,
                    &fit(&row.status, 100),
                    status_before.as_deref(),
                )
                .await;
            }
        }
        Ok(())
    }

    async fn claim_user_on_call_log_timeline_acknowledge(
        &self,
        id: &str,
        from_statuses: &[&str],
        acknowledged_at: DateTime<Utc>,
        status_message: &str,
    ) -> Result<bool, DomainError> {
        let Some(row_id) = uuid_of(id) else {
            return Ok(false);
        };
        let allowed: Vec<String> = from_statuses.iter().map(|s| (*s).to_string()).collect();
        let claimed_project: Option<Uuid> = sqlx::query_scalar(
            r#"UPDATE "UserOnCallLogTimeline"
               SET "status" = 'Acknowledged',
                   "statusMessage" = $3,
                   "isAcknowledged" = true,
                   "acknowledgedAt" = $4,
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL
                 AND "status" = ANY($2)
               RETURNING "projectId""#,
        )
        .bind(row_id)
        .bind(&allowed)
        .bind(status_message)
        .bind(acknowledged_at)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let claimed = claimed_project.is_some();
        if let Some(pid) = claimed_project {
            self.milestones().reach_in_background(
                pid.to_string(),
                ActivationMilestone::FirstNotificationDelivered,
                None,
            );
        }
        if let (true, Some(feed)) = (claimed, &self.paging_feed) {
            feed.notification_status_written(row_id, "Acknowledged", None)
                .await;
        }
        Ok(claimed)
    }

    async fn transition_user_on_call_log_timelines_status(
        &self,
        user_on_call_log_id: &str,
        from_statuses: &[&str],
        to_status: &str,
        status_message: &str,
    ) -> Result<u64, DomainError> {
        let Some(log_id) = uuid_of(user_on_call_log_id) else {
            return Ok(0);
        };
        let allowed: Vec<String> = from_statuses.iter().map(|s| (*s).to_string()).collect();
        let written: Vec<(Uuid, Uuid, Option<String>)> = sqlx::query_as(
            r#"UPDATE "UserOnCallLogTimeline" AS t
               SET "status" = $3,
                   "statusMessage" = $4,
                   "version" = t."version" + 1,
                   "updatedAt" = now()
               FROM (SELECT "_id", "status" FROM "UserOnCallLogTimeline"
                     WHERE "userNotificationLogId" = $1 AND "deletedAt" IS NULL
                       AND "status" = ANY($2)
                     FOR UPDATE) AS before
               WHERE t."_id" = before."_id"
               RETURNING t."_id", t."projectId", before."status""#,
        )
        .bind(log_id)
        .bind(&allowed)
        .bind(to_status)
        .bind(status_message)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        if is_notification_delivered_status(to_status) {
            let milestones = self.milestones();
            for (_, pid, _) in &written {
                milestones.reach_in_background(
                    pid.to_string(),
                    ActivationMilestone::FirstNotificationDelivered,
                    None,
                );
            }
        }
        if let Some(feed) = &self.paging_feed {
            for (id, _, before) in &written {
                feed.notification_status_written(*id, to_status, before.as_deref())
                    .await;
            }
        }
        Ok(written.len() as u64)
    }

    async fn resolve_user_display_names(
        &self,
        _project_id: &str,
        user_ids: &[String],
    ) -> Result<HashMap<String, String>, DomainError> {
        let uuids: Vec<Uuid> = user_ids.iter().filter_map(|s| uuid_of(s)).collect();
        if uuids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows: Vec<(Uuid, String)> = sqlx::query_as(
            r#"SELECT "_id", COALESCE(NULLIF(btrim("name"), ''), NULLIF(btrim("email"), ''), '')
               FROM "User"
               WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
        )
        .bind(&uuids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok(rows
            .into_iter()
            .filter(|(_, name)| !name.is_empty())
            .map(|(id, name)| (id.to_string().to_lowercase(), name))
            .collect())
    }

    async fn resolve_user_profiles(
        &self,
        _project_id: &str,
        user_ids: &[String],
    ) -> Result<HashMap<String, UserProfileSummary>, DomainError> {
        let uuids: Vec<Uuid> = user_ids.iter().filter_map(|s| uuid_of(s)).collect();
        if uuids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows: Vec<(Uuid, Option<String>, Option<String>, Option<Uuid>)> = sqlx::query_as(
            r#"SELECT "_id", "name", "email", "profilePictureId"
               FROM "User"
               WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
        )
        .bind(&uuids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok(rows
            .into_iter()
            .map(|(id, name, email, pic)| {
                let id_str = id.to_string().to_lowercase();
                (
                    id_str.clone(),
                    UserProfileSummary {
                        id: id_str,
                        name: name.filter(|s| !s.trim().is_empty()),
                        email: email.filter(|s| !s.trim().is_empty()),
                        profile_picture_id: pic.map(|u| u.to_string().to_lowercase()),
                    },
                )
            })
            .collect())
    }

    async fn find_accepted_project_member_ids(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<Option<HashSet<String>>, DomainError> {
        let Some(project_id) = uuid_of(project_id) else {
            return Ok(Some(HashSet::new()));
        };
        let ids: Vec<Uuid> = user_ids.iter().filter_map(|id| uuid_of(id)).collect();
        if ids.is_empty() {
            return Ok(Some(HashSet::new()));
        }
        let found: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "userId" FROM "TeamMember"
               WHERE "projectId" = $1
                 AND "userId" = ANY($2)
                 AND "hasAcceptedInvitation" = TRUE
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&ids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok(Some(
            found
                .into_iter()
                .map(|id| id.to_string().to_lowercase())
                .collect(),
        ))
    }

    async fn refresh_schedule_roster_snapshot(
        &self,
        schedule_id: &str,
        snapshot: &ScheduleRosterSnapshot,
        bump_version: bool,
    ) -> Result<(), DomainError> {
        let Some(id) = uuid_of(schedule_id) else {
            return Ok(());
        };
        let sql = if bump_version {
            r#"UPDATE "OnCallDutyPolicySchedule"
               SET "currentUserIdOnRoster" = $2,
                   "nextUserIdOnRoster" = $3,
                   "rosterStartAt" = $4,
                   "rosterHandoffAt" = $5,
                   "rosterNextStartAt" = $6,
                   "rosterNextHandoffAt" = $7,
                   "rosterTurnKey" = $8,
                   "rosterOffHoursUntil" = $9,
                   "rosterRefreshDueAt" = NULL,
                   "shiftConfigVersion" = COALESCE("shiftConfigVersion", 0) + 1,
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        } else {
            r#"UPDATE "OnCallDutyPolicySchedule"
               SET "currentUserIdOnRoster" = $2,
                   "nextUserIdOnRoster" = $3,
                   "rosterStartAt" = $4,
                   "rosterHandoffAt" = $5,
                   "rosterNextStartAt" = $6,
                   "rosterNextHandoffAt" = $7,
                   "rosterTurnKey" = $8,
                   "rosterOffHoursUntil" = $9,
                   "rosterRefreshDueAt" = NULL,
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        };
        sqlx::query(sql)
            .bind(id)
            .bind(optional_id(snapshot.current_user_id.as_deref())?)
            .bind(optional_id(snapshot.next_user_id.as_deref())?)
            .bind(snapshot.roster_start_at)
            .bind(snapshot.roster_handoff_at)
            .bind(snapshot.roster_next_start_at)
            .bind(snapshot.roster_next_handoff_at)
            .bind(snapshot.roster_turn_key.as_deref().map(|k| fit(k, 500)))
            .bind(snapshot.roster_off_hours_until)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        Ok(())
    }

    async fn mark_schedules_for_holiday_calendar_refresh(
        &self,
        calendar_id: &str,
    ) -> Result<u64, DomainError> {
        let Some(cal_id) = uuid_of(calendar_id) else {
            return Ok(0);
        };
        mark_schedules_off_on_holiday_calendars(&self.pool, &[cal_id])
            .await
            .map_err(failed)
    }

    async fn acknowledge_triggered_record(
        &self,
        project_id: &str,
        record_kind: TriggeredRecordKind,
        record_id: &str,
        user_id: &str,
        at: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        let (Some(proj_uuid), Some(rec_uuid), Some(user_uuid)) =
            (uuid_of(project_id), uuid_of(record_id), uuid_of(user_id))
        else {
            return Ok(false);
        };
        let (
            record_table,
            state_table,
            current_col,
            timeline_table,
            record_fk_col,
            timeline_state_col,
            triggered_col,
        ) = match record_kind {
            TriggeredRecordKind::Incident => (
                "Incident",
                "IncidentState",
                "currentIncidentStateId",
                "IncidentStateTimeline",
                "incidentId",
                "incidentStateId",
                "triggeredByIncidentId",
            ),
            TriggeredRecordKind::Alert => (
                "Alert",
                "AlertState",
                "currentAlertStateId",
                "AlertStateTimeline",
                "alertId",
                "alertStateId",
                "triggeredByAlertId",
            ),
            TriggeredRecordKind::IncidentEpisode => (
                "IncidentEpisode",
                "IncidentState",
                "currentIncidentStateId",
                "IncidentEpisodeStateTimeline",
                "incidentEpisodeId",
                "incidentStateId",
                "triggeredByIncidentEpisodeId",
            ),
            TriggeredRecordKind::AlertEpisode => (
                "AlertEpisode",
                "AlertState",
                "currentAlertStateId",
                "AlertEpisodeStateTimeline",
                "alertEpisodeId",
                "alertStateId",
                "triggeredByAlertEpisodeId",
            ),
            TriggeredRecordKind::TestPage => return Ok(false),
        };

        let mut tx = self.begin().await?;
        let cur_state_sql = format!(
            r#"SELECT "{current_col}" FROM "{record_table}"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               FOR UPDATE"#
        );
        let cur_state: Option<Option<Uuid>> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(cur_state_sql))
                .bind(rec_uuid)
                .bind(proj_uuid)
                .fetch_optional(&mut *tx)
                .await
                .map_err(failed)?;
        let Some(cur_state_id) = cur_state else {
            tx.rollback().await.map_err(failed)?;
            return Ok(false);
        };

        // Load project states to find the acknowledged state and verify current state < ack order.
        let states_sql = format!(
            r#"SELECT "_id", COALESCE("order", 0), COALESCE("isAcknowledgedState", FALSE), COALESCE("isResolvedState", FALSE)
               FROM "{state_table}"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY COALESCE("order", 0) ASC, "_id" ASC"#
        );
        let state_rows: Vec<(Uuid, i32, bool, bool)> =
            sqlx::query_as(sqlx::AssertSqlSafe(states_sql))
                .bind(proj_uuid)
                .fetch_all(&mut *tx)
                .await
                .map_err(failed)?;
        let Some((ack_state_id, ack_order, _, _)) =
            state_rows.iter().find(|(_, _, is_ack, _)| *is_ack).copied()
        else {
            tx.rollback().await.map_err(failed)?;
            return Ok(false);
        };
        if let Some(cur_id) = cur_state_id {
            if let Some((_, cur_order, cur_is_ack, cur_is_res)) =
                state_rows.iter().find(|(sid, _, _, _)| *sid == cur_id)
            {
                if *cur_is_ack || *cur_is_res || *cur_order >= ack_order {
                    tx.rollback().await.map_err(failed)?;
                    return Ok(false);
                }
            }
        }

        // Close any open state timeline row for this record.
        let close_tl_sql = format!(
            r#"UPDATE "{timeline_table}"
               SET "endsAt" = $2, "updatedAt" = now(), "version" = "version" + 1
               WHERE "{record_fk_col}" = $1 AND "endsAt" IS NULL AND "deletedAt" IS NULL"#
        );
        sqlx::query(sqlx::AssertSqlSafe(close_tl_sql))
            .bind(rec_uuid)
            .bind(at)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;

        // Insert the acknowledged state timeline row as the acknowledging user.
        let insert_tl_sql = format!(
            r#"INSERT INTO "{timeline_table}" (
                   "_id", "projectId", "{record_fk_col}", "{timeline_state_col}",
                   "createdByUserId", "startsAt", "isOwnerNotified",
                   "version", "createdByActorType", "createdByActorId", "createdAt", "updatedAt"
               ) VALUES (
                   $1, $2, $3, $4,
                   $5, $6, FALSE,
                   1, 'User', $5, now(), now()
               )"#
        );
        sqlx::query(sqlx::AssertSqlSafe(insert_tl_sql))
            .bind(Uuid::new_v4())
            .bind(proj_uuid)
            .bind(rec_uuid)
            .bind(ack_state_id)
            .bind(user_uuid)
            .bind(at)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;

        // Advance the record's current state column.
        let update_rec_sql = format!(
            r#"UPDATE "{record_table}"
               SET "{current_col}" = $2, "version" = "version" + 1, "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        );
        sqlx::query(sqlx::AssertSqlSafe(update_rec_sql))
            .bind(rec_uuid)
            .bind(ack_state_id)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;

        // Start acknowledgement timeout clocks for policies on this record that configure one.
        let start_clock_sql = format!(
            r#"UPDATE "OnCallDutyPolicyExecutionLog" AS log
               SET "acknowledgementTimeoutStartedAt" = COALESCE(log."acknowledgementTimeoutStartedAt", $2),
                   "version" = log."version" + 1,
                   "updatedAt" = now()
               FROM "OnCallDutyPolicy" AS pol
               WHERE log."{triggered_col}" = $1
                 AND log."onCallDutyPolicyId" = pol."_id"
                 AND log."deletedAt" IS NULL
                 AND pol."deletedAt" IS NULL
                 AND COALESCE(pol."isArchived", FALSE) = FALSE
                 AND COALESCE(log."isObserverPage", FALSE) = FALSE
                 AND pol."acknowledgementTimeoutInMinutes" IS NOT NULL
                 AND pol."acknowledgementTimeoutInMinutes" > 0
                 AND log."acknowledgementTimeoutStartedAt" IS NULL"#
        );
        sqlx::query(sqlx::AssertSqlSafe(start_clock_sql))
            .bind(rec_uuid)
            .bind(at)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;

        // Answer open person pages (and hand-started pages) of this user on this record.
        let answer_person_sql = format!(
            r#"UPDATE "UserOnCallLog"
               SET "status" = 'Completed',
                   "acknowledgedAt" = COALESCE("acknowledgedAt", $3),
                   "acknowledgedByUserId" = COALESCE("acknowledgedByUserId", $2),
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "{triggered_col}" = $1
                 AND "userId" = $2
                 AND "deletedAt" IS NULL
                 AND "status" IN ('Scheduled', 'Started', 'Executing', 'Already Paged')"#
        );
        sqlx::query(sqlx::AssertSqlSafe(answer_person_sql))
            .bind(rec_uuid)
            .bind(user_uuid)
            .bind(at)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;

        tx.commit().await.map_err(failed)?;
        if matches!(
            record_kind,
            TriggeredRecordKind::Incident | TriggeredRecordKind::Alert
        ) {
            self.milestones().reach_in_background(
                proj_uuid.to_string(),
                ActivationMilestone::FirstIncidentOrAlertAcknowledged,
                Some(at),
            );
        }
        Ok(true)
    }

    async fn start_ack_timeout_on_page_acknowledged(
        &self,
        execution_log_id: &str,
        acknowledged_at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        let Some(exec_uuid) = uuid_of(execution_log_id) else {
            return Ok(());
        };
        sqlx::query(
            r#"UPDATE "OnCallDutyPolicyExecutionLog" AS log
               SET "acknowledgementTimeoutStartedAt" = $2,
                   "version" = log."version" + 1,
                   "updatedAt" = now()
               FROM "OnCallDutyPolicy" AS pol
               WHERE log."_id" = $1
                 AND log."onCallDutyPolicyId" = pol."_id"
                 AND log."deletedAt" IS NULL
                 AND pol."deletedAt" IS NULL
                 AND COALESCE(pol."isArchived", FALSE) = FALSE
                 AND COALESCE(log."isObserverPage", FALSE) = FALSE
                 AND pol."acknowledgementTimeoutInMinutes" IS NOT NULL
                 AND pol."acknowledgementTimeoutInMinutes" > 0
                 AND (
                     log."triggeredByIncidentId" IS NOT NULL
                     OR log."triggeredByAlertId" IS NOT NULL
                     OR log."triggeredByIncidentEpisodeId" IS NOT NULL
                     OR log."triggeredByAlertEpisodeId" IS NOT NULL
                 )"#,
        )
        .bind(exec_uuid)
        .bind(acknowledged_at)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    async fn record_first_paged_at(
        &self,
        record_kind: TriggeredRecordKind,
        record_id: &str,
        at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        let Some(rec_uuid) = uuid_of(record_id) else {
            return Ok(());
        };
        let table_name = match record_kind {
            TriggeredRecordKind::Incident => "Incident",
            TriggeredRecordKind::Alert => "Alert",
            TriggeredRecordKind::IncidentEpisode => "IncidentEpisode",
            TriggeredRecordKind::AlertEpisode => "AlertEpisode",
            TriggeredRecordKind::TestPage => return Ok(()),
        };
        let sql = format!(
            r#"UPDATE "{table_name}"
               SET "firstPagedAt" = $2,
                   "updatedAt" = now()
               WHERE "_id" = $1
                 AND "firstPagedAt" IS NULL
                 AND "deletedAt" IS NULL"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(rec_uuid)
            .bind(at)
            .execute(&self.pool)
            .await
            .map_err(failed)?;
        Ok(())
    }

    async fn list_user_projects_with_on_call_policies(
        &self,
        user_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        let Some(uid) = uuid_of(user_id) else {
            return Ok(Vec::new());
        };
        let rows: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT tm."projectId"
               FROM "TeamMember" tm
               INNER JOIN "Project" p ON p."_id" = tm."projectId" AND p."deletedAt" IS NULL
               WHERE tm."userId" = $1
                 AND tm."hasAcceptedInvitation" = TRUE
                 AND tm."deletedAt" IS NULL
               ORDER BY tm."projectId" ASC"#,
        )
        .bind(uid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        Ok(rows
            .into_iter()
            .map(|id| id.to_string().to_lowercase())
            .collect())
    }
}

#[derive(Clone, Copy)]
enum MaskedIdentifierKind {
    Email,
    Phone,
    Handle,
}

/// Masks a personal notification identifier as Node's `OnCallReadinessService.maskIdentifier`
/// does, never double-masking values that already contain `•••`.
fn mask_identifier(value: Option<&str>, kind: MaskedIdentifierKind) -> String {
    let trimmed = value.map(str::trim).unwrap_or("");
    if trimmed.is_empty() {
        return IDENTIFIER_MASK.to_string();
    }
    if trimmed.contains(IDENTIFIER_MASK) {
        return trimmed.to_string();
    }
    match kind {
        MaskedIdentifierKind::Email => {
            let Some(at_idx) = trimmed.rfind('@') else {
                return mask_identifier(Some(trimmed), MaskedIdentifierKind::Handle);
            };
            if at_idx == 0 {
                return mask_identifier(Some(trimmed), MaskedIdentifierKind::Handle);
            }
            let local = &trimmed[..at_idx];
            let domain = &trimmed[at_idx + 1..];
            let first: String = local.chars().take(1).collect();
            format!("{first}{IDENTIFIER_MASK}@{domain}")
        }
        MaskedIdentifierKind::Phone => {
            let digits: String = trimmed.chars().filter(char::is_ascii_digit).collect();
            if digits.len() <= REVEALED_PHONE_DIGITS {
                return IDENTIFIER_MASK.to_string();
            }
            let last_four = &digits[digits.len() - REVEALED_PHONE_DIGITS..];
            let prefix = if digits.len() > 10 {
                format!("+{} ", &digits[..digits.len() - 10])
            } else {
                String::new()
            };
            format!("{prefix}{IDENTIFIER_MASK} {IDENTIFIER_MASK} {last_four}")
        }
        MaskedIdentifierKind::Handle => {
            let (prefix, body) = match trimmed.strip_prefix('@') {
                Some(rest) => ("@", rest),
                None => ("", trimmed),
            };
            let head: String = body.chars().take(2).collect();
            format!("{prefix}{head}{IDENTIFIER_MASK}")
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn upsert_readiness_method(
    tx: &mut Transaction<'static, Postgres>,
    table: &MethodTable,
    project_id: Uuid,
    user_id: Uuid,
    method_id: Uuid,
    raw_ident: &str,
    is_masked: bool,
    is_verified: bool,
    is_added_by_admin: bool,
) -> Result<(), DomainError> {
    match table.table {
        "UserPush" => {
            let device_name = fit(raw_ident, 100);
            let token = method_id.to_string();
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "UserPush" ("_id", "projectId", "userId", "deviceToken",
                       "deviceType", "deviceName", "isVerified", "version",
                       "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $4, 'iOS', NULLIF($5, ''), $6, 1, '{SYSTEM_ACTOR}', now(), now())
                   ON CONFLICT ("_id") DO UPDATE SET
                       "deviceName" = CASE WHEN $7 THEN "UserPush"."deviceName" ELSE EXCLUDED."deviceName" END,
                       "isVerified" = EXCLUDED."isVerified", "deletedAt" = NULL,
                       "version" = "UserPush"."version" + 1, "updatedAt" = now()"#
            )))
            .bind(method_id)
            .bind(project_id)
            .bind(user_id)
            .bind(&token)
            .bind(&device_name)
            .bind(is_verified)
            .bind(is_masked)
            .execute(&mut **tx)
            .await
            .map_err(failed)?;
        }
        "UserEmail" => {
            let email = if raw_ident.is_empty() {
                format!("{user_id}@example.com")
            } else {
                fit(raw_ident, 100)
            };
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "UserEmail" ("_id", "projectId", "userId", "email",
                       "isVerified", "isAddedByAdmin", "verificationCode", "version",
                       "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $4, $5, $6, 'verified', 1, '{SYSTEM_ACTOR}', now(), now())
                   ON CONFLICT ("_id") DO UPDATE SET
                       "email" = CASE WHEN $7 THEN "UserEmail"."email" ELSE EXCLUDED."email" END,
                       "isVerified" = EXCLUDED."isVerified",
                       "isAddedByAdmin" = EXCLUDED."isAddedByAdmin", "deletedAt" = NULL,
                       "version" = "UserEmail"."version" + 1, "updatedAt" = now()"#
            )))
            .bind(method_id)
            .bind(project_id)
            .bind(user_id)
            .bind(&email)
            .bind(is_verified)
            .bind(is_added_by_admin)
            .bind(is_masked)
            .execute(&mut **tx)
            .await
            .map_err(failed)?;
        }
        "UserSMS" | "UserCall" | "UserWhatsApp" => {
            let phone = if raw_ident.is_empty() {
                "+14155550100".to_string()
            } else {
                fit(raw_ident, 30)
            };
            let tbl = table.table;
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "{tbl}" ("_id", "projectId", "userId", "phone",
                       "isVerified", "isAddedByAdmin", "verificationCode", "version",
                       "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $4, $5, $6, 'verified', 1, '{SYSTEM_ACTOR}', now(), now())
                   ON CONFLICT ("_id") DO UPDATE SET
                       "phone" = CASE WHEN $7 THEN "{tbl}"."phone" ELSE EXCLUDED."phone" END,
                       "isVerified" = EXCLUDED."isVerified",
                       "isAddedByAdmin" = EXCLUDED."isAddedByAdmin", "deletedAt" = NULL,
                       "version" = "{tbl}"."version" + 1, "updatedAt" = now()"#
            )))
            .bind(method_id)
            .bind(project_id)
            .bind(user_id)
            .bind(&phone)
            .bind(is_verified)
            .bind(is_added_by_admin)
            .bind(is_masked)
            .execute(&mut **tx)
            .await
            .map_err(failed)?;
        }
        "UserTelegram" => {
            let handle = fit(raw_ident, 100);
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "UserTelegram" ("_id", "projectId", "userId",
                       "telegramUserHandle", "isVerified", "verificationCode", "version",
                       "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, NULLIF($4, ''), $5, 'verified', 1, '{SYSTEM_ACTOR}', now(), now())
                   ON CONFLICT ("_id") DO UPDATE SET
                       "telegramUserHandle" = CASE WHEN $6 THEN "UserTelegram"."telegramUserHandle" ELSE EXCLUDED."telegramUserHandle" END,
                       "isVerified" = EXCLUDED."isVerified", "deletedAt" = NULL,
                       "version" = "UserTelegram"."version" + 1, "updatedAt" = now()"#
            )))
            .bind(method_id)
            .bind(project_id)
            .bind(user_id)
            .bind(&handle)
            .bind(is_verified)
            .bind(is_masked)
            .execute(&mut **tx)
            .await
            .map_err(failed)?;
        }
        "UserSlack" => {
            let handle = fit(raw_ident, 100);
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "UserSlack" ("_id", "projectId", "userId", "slackUserName",
                       "isVerified", "version", "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, NULLIF($4, ''), $5, 1, '{SYSTEM_ACTOR}', now(), now())
                   ON CONFLICT ("_id") DO UPDATE SET
                       "slackUserName" = CASE WHEN $6 THEN "UserSlack"."slackUserName" ELSE EXCLUDED."slackUserName" END,
                       "isVerified" = EXCLUDED."isVerified", "deletedAt" = NULL,
                       "version" = "UserSlack"."version" + 1, "updatedAt" = now()"#
            )))
            .bind(method_id)
            .bind(project_id)
            .bind(user_id)
            .bind(&handle)
            .bind(is_verified)
            .bind(is_masked)
            .execute(&mut **tx)
            .await
            .map_err(failed)?;
        }
        "UserMicrosoftTeams" => {
            let handle = fit(raw_ident, 100);
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "UserMicrosoftTeams" ("_id", "projectId", "userId",
                       "microsoftTeamsUserName", "isVerified", "version",
                       "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, NULLIF($4, ''), $5, 1, '{SYSTEM_ACTOR}', now(), now())
                   ON CONFLICT ("_id") DO UPDATE SET
                       "microsoftTeamsUserName" = CASE WHEN $6 THEN "UserMicrosoftTeams"."microsoftTeamsUserName" ELSE EXCLUDED."microsoftTeamsUserName" END,
                       "isVerified" = EXCLUDED."isVerified", "deletedAt" = NULL,
                       "version" = "UserMicrosoftTeams"."version" + 1, "updatedAt" = now()"#
            )))
            .bind(method_id)
            .bind(project_id)
            .bind(user_id)
            .bind(&handle)
            .bind(is_verified)
            .bind(is_masked)
            .execute(&mut **tx)
            .await
            .map_err(failed)?;
        }
        "UserMattermost" => {
            let handle = fit(raw_ident, 100);
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "UserMattermost" ("_id", "projectId", "userId",
                       "mattermostUserName", "isVerified", "version",
                       "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, NULLIF($4, ''), $5, 1, '{SYSTEM_ACTOR}', now(), now())
                   ON CONFLICT ("_id") DO UPDATE SET
                       "mattermostUserName" = CASE WHEN $6 THEN "UserMattermost"."mattermostUserName" ELSE EXCLUDED."mattermostUserName" END,
                       "isVerified" = EXCLUDED."isVerified", "deletedAt" = NULL,
                       "version" = "UserMattermost"."version" + 1, "updatedAt" = now()"#
            )))
            .bind(method_id)
            .bind(project_id)
            .bind(user_id)
            .bind(&handle)
            .bind(is_verified)
            .bind(is_masked)
            .execute(&mut **tx)
            .await
            .map_err(failed)?;
        }
        "UserWebhook" => {
            let name = if raw_ident.is_empty() {
                "Webhook".to_string()
            } else {
                fit(raw_ident, 100)
            };
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "UserWebhook" ("_id", "projectId", "userId", "name",
                       "webhookUrl", "version", "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $4, 'https://example.com/webhook', 1, '{SYSTEM_ACTOR}', now(), now())
                   ON CONFLICT ("_id") DO UPDATE SET
                       "name" = CASE WHEN $5 THEN "UserWebhook"."name" ELSE EXCLUDED."name" END,
                       "deletedAt" = NULL,
                       "version" = "UserWebhook"."version" + 1, "updatedAt" = now()"#
            )))
            .bind(method_id)
            .bind(project_id)
            .bind(user_id)
            .bind(&name)
            .bind(is_masked)
            .execute(&mut **tx)
            .await
            .map_err(failed)?;
        }
        "CustomNotificationChannel" => {
            let name = if raw_ident.is_empty() {
                "Custom Channel".to_string()
            } else {
                fit(raw_ident, 100)
            };
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "CustomNotificationChannel" ("_id", "name", "secret",
                       "isEnabled", "pageEveryoneByDefault", "version",
                       "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, 'secret', true, true, 1, '{SYSTEM_ACTOR}', now(), now())
                   ON CONFLICT ("_id") DO UPDATE SET
                       "name" = CASE WHEN $3 THEN "CustomNotificationChannel"."name" ELSE EXCLUDED."name" END,
                       "isEnabled" = true, "deletedAt" = NULL,
                       "version" = "CustomNotificationChannel"."version" + 1, "updatedAt" = now()"#
            )))
            .bind(method_id)
            .bind(&name)
            .bind(is_masked)
            .execute(&mut **tx)
            .await
            .map_err(failed)?;
        }
        _ => {
            return Err(DomainError::BadData(format!(
                "Unsupported readiness method table: {}",
                table.table
            )));
        }
    }
    Ok(())
}

/// Whose readiness is read.
#[derive(Clone, Copy)]
enum Whom<'a> {
    /// Every member of the project, or the one named.
    Members(Option<Uuid>),
    /// These people, in the project or not.
    People(&'a [Uuid]),
}

/// How somebody who has not joined yet was invited: the name typed for them, and the address.
#[derive(Debug, Default)]
struct Invitation {
    name: Option<String>,
    email: Option<String>,
}

impl PgOnCallStore {
    /// What the readiness of `whom` is worked out from, however many they are: somebody with no
    /// account any more is left out.
    async fn read_readiness(
        &self,
        project_id: Uuid,
        whom: Whom<'_>,
    ) -> Result<Vec<ReadinessFacts>, DomainError> {
        // 1. Their memberships of the project's teams, accepted or not, the newest first.
        let asked: Option<Vec<Uuid>> = match whom {
            Whom::Members(member) => member.map(|id| vec![id]),
            Whom::People(people) => Some(people.to_vec()),
        };
        type MembershipRow = (Uuid, Option<Uuid>, bool, Option<String>, Option<String>);
        let memberships: Vec<MembershipRow> = sqlx::query_as(
            r#"SELECT m."userId", m."teamId", m."hasAcceptedInvitation",
                      NULLIF(BTRIM(m."inviteeName"), ''), NULLIF(BTRIM(m."inviteeEmail"), '')
               FROM "TeamMember" m
               WHERE m."projectId" = $1 AND m."deletedAt" IS NULL
                 AND ($2::uuid[] IS NULL OR m."userId" = ANY($2))
               ORDER BY m."createdAt" DESC, m."_id""#,
        )
        .bind(project_id)
        .bind(&asked)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;

        let mut teams_by_user: BTreeMap<Uuid, BTreeSet<String>> = BTreeMap::new();
        let mut invitations: HashMap<Uuid, Invitation> = HashMap::new();
        for (uid, team_id, is_accepted, name, email) in memberships {
            if is_accepted {
                let teams = teams_by_user.entry(uid).or_default();
                teams.extend(team_id.map(|id| id.to_string()));
            } else {
                let invitation = invitations.entry(uid).or_default();
                invitation.name = invitation.name.take().or(name);
                invitation.email = invitation.email.take().or(email);
            }
        }
        let user_ids: Vec<Uuid> = match (whom, asked) {
            (Whom::People(_), Some(people)) => people,
            _ => teams_by_user.keys().copied().collect(),
        };
        if user_ids.is_empty() {
            return Ok(Vec::new());
        }

        // 2. Load User rows.
        type ReadinessUserRow = (Uuid, String, String, Option<String>, Option<Uuid>);
        let user_rows: Vec<ReadinessUserRow> = sqlx::query_as(
            r#"SELECT u."_id", COALESCE(u."name", ''), u."email", u."timezone", u."profilePictureId"
               FROM "User" u
               WHERE u."_id" = ANY($1) AND u."deletedAt" IS NULL
               ORDER BY u."_id""#,
        )
        .bind(&user_ids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        if user_rows.is_empty() {
            return Ok(Vec::new());
        }

        // 3. GlobalConfig.allowUnverifiedAdminPhoneNotifications.
        let allow_unverified_admin_phone: bool = sqlx::query_scalar(
            r#"SELECT "allowUnverifiedAdminPhoneNotifications"
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?
        .unwrap_or(false);

        // 4. All 10 personal notification method tables (never selecting UserWebhook.webhookUrl).
        type MethodQueryRow = (Uuid, Uuid, String, i32, Option<String>, bool, bool, String);
        let personal_methods: Vec<MethodQueryRow> = sqlx::query_as(
            r#"SELECT m."userId", m."_id", 'Push'::text, 0, m."deviceName"::text,
                      m."isVerified", false, 'handle'::text
               FROM "UserPush" m
               WHERE m."projectId" = $1 AND m."userId" = ANY($2) AND m."deletedAt" IS NULL

               UNION ALL

               SELECT m."userId", m."_id", 'Email'::text, 1, m."email"::text,
                      m."isVerified", m."isAddedByAdmin", 'email'::text
               FROM "UserEmail" m
               WHERE m."projectId" = $1 AND m."userId" = ANY($2) AND m."deletedAt" IS NULL

               UNION ALL

               SELECT m."userId", m."_id", 'Slack'::text, 2, m."slackUserName"::text,
                      m."isVerified", false, 'handle'::text
               FROM "UserSlack" m
               WHERE m."projectId" = $1 AND m."userId" = ANY($2) AND m."deletedAt" IS NULL

               UNION ALL

               SELECT m."userId", m."_id", 'Microsoft Teams'::text, 3, m."microsoftTeamsUserName"::text,
                      m."isVerified", false, 'handle'::text
               FROM "UserMicrosoftTeams" m
               WHERE m."projectId" = $1 AND m."userId" = ANY($2) AND m."deletedAt" IS NULL

               UNION ALL

               SELECT m."userId", m."_id", 'Mattermost'::text, 4, m."mattermostUserName"::text,
                      m."isVerified", false, 'handle'::text
               FROM "UserMattermost" m
               WHERE m."projectId" = $1 AND m."userId" = ANY($2) AND m."deletedAt" IS NULL

               UNION ALL

               SELECT m."userId", m."_id", 'SMS'::text, 6, m."phone"::text,
                      m."isVerified", m."isAddedByAdmin", 'phone'::text
               FROM "UserSMS" m
               WHERE m."projectId" = $1 AND m."userId" = ANY($2) AND m."deletedAt" IS NULL

               UNION ALL

               SELECT m."userId", m."_id", 'Call'::text, 7, m."phone"::text,
                      m."isVerified", m."isAddedByAdmin", 'phone'::text
               FROM "UserCall" m
               WHERE m."projectId" = $1 AND m."userId" = ANY($2) AND m."deletedAt" IS NULL

               UNION ALL

               SELECT m."userId", m."_id", 'WhatsApp'::text, 8, m."phone"::text,
                      m."isVerified", m."isAddedByAdmin", 'phone'::text
               FROM "UserWhatsApp" m
               WHERE m."projectId" = $1 AND m."userId" = ANY($2) AND m."deletedAt" IS NULL

               UNION ALL

               SELECT m."userId", m."_id", 'Telegram'::text, 9, m."telegramUserHandle"::text,
                      m."isVerified", false, 'handle'::text
               FROM "UserTelegram" m
               WHERE m."projectId" = $1 AND m."userId" = ANY($2) AND m."deletedAt" IS NULL

               UNION ALL

               SELECT m."userId", m."_id", 'Webhook'::text, 10, m."name"::text,
                      true, false, 'handle'::text
               FROM "UserWebhook" m
               WHERE m."projectId" = $1 AND m."userId" = ANY($2) AND m."deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&user_ids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;

        // 5. Enabled server-level custom notification channels: none while custom channels are
        // not active, as no page reaches one then (Node's `getChannelsThatAreOn`).
        let custom_channels: Vec<(Uuid, String, bool)> =
            if custom_channels_are_active(self.enterprise_features.as_ref()) {
                sqlx::query_as(
                    r#"SELECT "_id", "name", "pageEveryoneByDefault"
                       FROM "CustomNotificationChannel"
                       WHERE "isEnabled" = true AND "deletedAt" IS NULL
                       ORDER BY "name", "_id""#,
                )
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?
            } else {
                Vec::new()
            };

        // 6. Severities for the coverage grid.
        let incident_severities: Vec<(Uuid, String)> = sqlx::query_as(
            r#"SELECT "_id", "name"
               FROM "IncidentSeverity"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND NOT "isArchived"
               ORDER BY "order", "_id""#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;

        let alert_severities: Vec<(Uuid, String)> = sqlx::query_as(
            r#"SELECT "_id", "name"
               FROM "AlertSeverity"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND NOT "isArchived"
               ORDER BY "order", "_id""#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;

        // 7. User notification rules for coverage & custom channel association.
        let rule_types: Vec<&str> = LADDER_RULE_TYPES.iter().map(|(name, _)| *name).collect();
        type RuleQueryRow = (Uuid, String, Option<Uuid>, Option<Uuid>, bool, Option<Uuid>);
        let rule_rows: Vec<RuleQueryRow> = sqlx::query_as(
            r#"SELECT "userId", "ruleType", "incidentSeverityId", "alertSeverityId",
                      COALESCE("isOptOut", false), "customNotificationChannelId"
               FROM "UserNotificationRule"
               WHERE "projectId" = $1 AND "userId" = ANY($2)
                 AND "ruleType" = ANY($3) AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&user_ids)
        .bind(&rule_types)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;

        let mut coverage_index: HashMap<(Uuid, String, Option<Uuid>), (bool, bool)> =
            HashMap::new();
        let mut custom_channels_by_user: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
        for (uid, rule_type, inc_sev, alert_sev, is_opt_out, custom_ch_id) in rule_rows {
            if let Some(cid) = custom_ch_id {
                custom_channels_by_user.entry(uid).or_default().insert(cid);
            }
            let is_incident = LADDER_RULE_TYPES
                .iter()
                .find(|(name, _)| *name == rule_type.as_str())
                .is_some_and(|(_, is_inc)| *is_inc);
            let sev = if is_incident { inc_sev } else { alert_sev };
            let entry = coverage_index
                .entry((uid, rule_type, sev))
                .or_insert((false, false));
            if is_opt_out {
                entry.1 = true;
            } else {
                entry.0 = true;
            }
        }

        // 8. The methods a page may go to none of whose last pages arrived.
        let judged: Vec<(Uuid, &str)> = personal_methods
            .iter()
            .filter(|(_, _, channel, _, _, is_verified, is_added_by_admin, _)| {
                *is_verified
                    || (allow_unverified_admin_phone
                        && *is_added_by_admin
                        && matches!(channel.as_str(), "SMS" | "Call"))
            })
            .map(|(_, method_id, channel, ..)| (*method_id, channel.as_str()))
            .collect();
        let undelivered = self.read_undelivered(project_id, &judged).await?;

        // 9. Setup reminder timestamps: in-store map + EmailLog fallback.
        let email_reminders: Vec<(Uuid, DateTime<Utc>)> = sqlx::query_as(
            r#"SELECT "userId", MAX("createdAt")
               FROM "EmailLog"
               WHERE "projectId" = $1
                 AND "userId" = ANY($2)
                 AND "deletedAt" IS NULL
                 AND "status" = 'Success'
                 AND (
                     "subject" ILIKE 'Finish setting up your on-call notifications%'
                     OR "subject" ILIKE 'Finish your on-call notification setup%'
                     OR "subject" ILIKE 'Action needed: nothing can page you%'
                 )
               GROUP BY "userId""#,
        )
        .bind(project_id)
        .bind(&user_ids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let mut reminder_by_user: HashMap<Uuid, DateTime<Utc>> =
            email_reminders.into_iter().collect();
        {
            let guard = self.setup_reminders.read();
            for uid in &user_ids {
                if let Some(&mem_ts) = guard.get(&(project_id, *uid)) {
                    reminder_by_user
                        .entry(*uid)
                        .and_modify(|existing| {
                            if mem_ts > *existing {
                                *existing = mem_ts;
                            }
                        })
                        .or_insert(mem_ts);
                }
            }
        }

        // 10. Group methods per user in display order.
        let mut methods_by_user: HashMap<Uuid, Vec<(i32, ReadinessMethodRecord)>> = HashMap::new();
        for (uid, mid, mtype, rank, raw_ident, is_verified, is_added_by_admin, mask_kind) in
            personal_methods
        {
            let kind = match mask_kind.as_str() {
                "email" => MaskedIdentifierKind::Email,
                "phone" => MaskedIdentifierKind::Phone,
                _ => MaskedIdentifierKind::Handle,
            };
            let is_usable_unverified = !is_verified
                && is_added_by_admin
                && allow_unverified_admin_phone
                && matches!(mtype.as_str(), "SMS" | "Call");
            methods_by_user.entry(uid).or_default().push((
                rank,
                ReadinessMethodRecord {
                    method_id: mid.to_string(),
                    method_type: mtype,
                    masked_identifier: mask_identifier(raw_ident.as_deref(), kind),
                    is_verified,
                    is_added_by_admin,
                    is_usable_unverified,
                    is_undelivered: undelivered.contains_key(&mid),
                },
            ));
        }

        // Attach enabled custom notification channels.
        for (uid, _, _, _, _) in &user_rows {
            let user_custom = custom_channels_by_user.get(uid);
            for (cid, cname, pages_everyone) in &custom_channels {
                if *pages_everyone || user_custom.is_some_and(|set| set.contains(cid)) {
                    methods_by_user.entry(*uid).or_default().push((
                        5,
                        ReadinessMethodRecord {
                            method_id: cid.to_string(),
                            method_type: "Custom Channel".to_string(),
                            // The admin's label for everyone, and no secret of theirs.
                            masked_identifier: cname.clone(),
                            is_verified: true,
                            is_added_by_admin: false,
                            is_usable_unverified: false,
                            is_undelivered: false,
                        },
                    ));
                }
            }
        }

        // 11. What each person's readiness is worked out from.
        let project_id_str = project_id.to_string();
        let paging_everyone: HashSet<String> = custom_channels
            .iter()
            .filter(|(_, _, pages_everyone)| *pages_everyone)
            .map(|(id, ..)| id.to_string())
            .collect();
        let mut people = Vec::with_capacity(user_rows.len());
        for (uid, mut user_name, mut user_email, timezone, mut profile_pic_id) in user_rows {
            let mut user_methods = methods_by_user.remove(&uid).unwrap_or_default();
            user_methods.sort_by(|a, b| {
                a.0.cmp(&b.0)
                    .then_with(|| a.1.method_id.cmp(&b.1.method_id))
            });
            let methods: Vec<ReadinessMethodRecord> =
                user_methods.into_iter().map(|(_, m)| m).collect();

            let mut coverage = Vec::new();
            for (rule_type, is_incident) in LADDER_RULE_TYPES {
                let severities = if is_incident {
                    &incident_severities
                } else {
                    &alert_severities
                };
                for (sev_id, sev_name) in severities {
                    let (has_rule, is_opt_out) = coverage_index
                        .get(&(uid, rule_type.to_string(), Some(*sev_id)))
                        .copied()
                        .unwrap_or((false, false));
                    coverage.push(ReadinessCoverageCellRecord {
                        rule_type: rule_type.to_string(),
                        severity_id: Some(sev_id.to_string()),
                        severity_name: Some(sev_name.clone()),
                        has_rule,
                        is_opt_out,
                    });
                }
            }

            let standing = if teams_by_user.contains_key(&uid) {
                Standing::Member
            } else if let Some(invitation) = invitations.remove(&uid) {
                // The project sees no more of somebody who has not joined than it invited.
                user_email = invitation.email.unwrap_or(user_email);
                user_name = invitation.name.unwrap_or_else(|| user_email.clone());
                profile_pic_id = None;
                Standing::Invited
            } else {
                Standing::NotAMember
            };
            let undelivered = methods
                .iter()
                .filter_map(|method| {
                    let id = Uuid::parse_str(&method.method_id).ok()?;
                    Some((method.method_id.clone(), undelivered.get(&id)?.clone()))
                })
                .collect();
            people.push(ReadinessFacts {
                profile: UserReadinessProfile {
                    user_id: uid.to_string(),
                    project_id: project_id_str.clone(),
                    user_name,
                    user_email,
                    user_profile_picture_id: profile_pic_id.map(|id| id.to_string()),
                    timezone,
                    methods,
                    coverage,
                    team_ids: teams_by_user
                        .remove(&uid)
                        .map(|teams| teams.into_iter().collect())
                        .unwrap_or_default(),
                    last_setup_reminder_sent_at: reminder_by_user.get(&uid).copied(),
                },
                standing,
                undelivered,
                paging_everyone: paging_everyone.clone(),
            });
        }
        Ok(people)
    }

    /// Which of `methods` - each with its channel - had none of their last pages arrive, for a
    /// reason that is their owner's, with the codes of it (`OnCallMethodDeliveries`).
    async fn read_undelivered(
        &self,
        project_id: Uuid,
        methods: &[(Uuid, &str)],
    ) -> Result<HashMap<Uuid, Vec<String>>, DomainError> {
        let mut undelivered = HashMap::new();
        for (channel, column) in JUDGED_CHANNELS {
            let ids: Vec<Uuid> = methods
                .iter()
                .filter(|(_, of)| *of == channel)
                .map(|(id, _)| *id)
                .collect();
            if ids.is_empty() {
                continue;
            }
            // An SMS Twilio refused at once has no report of its delivery: its log has the code.
            let sms_code = if channel == "SMS" {
                r#"(SELECT l."errorCode" FROM "SmsLog" l
                    WHERE l."userOnCallLogTimelineId" = sent."_id" AND l."deletedAt" IS NULL
                    ORDER BY l."createdAt" DESC LIMIT 1)"#
            } else {
                "NULL::text"
            };
            let rows: Vec<(Uuid, String, String, Option<String>)> =
                sqlx::query_as(sqlx::AssertSqlSafe(format!(
                    r#"SELECT sent.method_id, sent."status", COALESCE(sent."statusMessage", ''),
                              {sms_code}
                       FROM (
                           SELECT t."_id", t."{column}" AS method_id, t."status",
                                  t."statusMessage",
                                  ROW_NUMBER() OVER (
                                      PARTITION BY t."{column}"
                                      ORDER BY t."createdAt" DESC, t."_id" DESC
                                  ) AS place
                           FROM "UserOnCallLogTimeline" t
                           WHERE t."projectId" = $1 AND t."{column}" = ANY($2)
                             AND t."deletedAt" IS NULL
                             AND t."createdAt" >= now() - interval '30 days'
                             AND t."status" IN ('Sent', 'Error', 'Not Answered', 'Acknowledged',
                                                'Passed On', 'Success')
                       ) sent
                       WHERE sent.place <= $3
                       ORDER BY sent.method_id, sent.place"#
                )))
                .bind(project_id)
                .bind(&ids)
                .bind(i64::try_from(PAGES_JUDGED).unwrap_or(i64::MAX))
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?;
            let mut pages: HashMap<Uuid, Vec<SentPage>> = HashMap::new();
            for (method_id, status, status_message, sms_code) in rows {
                pages.entry(method_id).or_default().push(SentPage {
                    status,
                    status_message,
                    sms_code,
                });
            }
            undelivered.extend(pages.into_iter().filter_map(|(method_id, pages)| {
                Some((method_id, refused_by_recipient(channel, &pages)?))
            }));
        }
        Ok(undelivered)
    }
}

/// Tells the schedules that are off on `calendar_ids`' holidays that their holidays changed,
/// as Node's `HolidayService.tellCalendarsChanged` does: the schedules of the layers on those
/// calendars (`getScheduleIdsOffOnHolidayCalendars`; a schedule has no calendar of its own)
/// have their shifts' version bumped (`propagateShiftConfigChange`) and their roster worked
/// out again by the next roster run (`rosterRefreshDueAt`). Returns how many it told.
pub(crate) async fn mark_schedules_off_on_holiday_calendars<'e, E>(
    executor: E,
    calendar_ids: &[Uuid],
) -> Result<u64, sqlx::Error>
where
    E: sqlx::PgExecutor<'e>,
{
    if calendar_ids.is_empty() {
        return Ok(0);
    }
    let res = sqlx::query(
        r#"UPDATE "OnCallDutyPolicySchedule"
           SET "rosterRefreshDueAt" = now(),
               "shiftConfigVersion" = COALESCE("shiftConfigVersion", 0) + 1,
               "version" = "version" + 1,
               "updatedAt" = now()
           WHERE "deletedAt" IS NULL
             AND "_id" IN (
                 SELECT DISTINCT "onCallDutyPolicyScheduleId"
                 FROM "OnCallDutyPolicyScheduleLayer"
                 WHERE "holidayCalendarId" = ANY($1) AND "deletedAt" IS NULL
             )"#,
    )
    .bind(calendar_ids)
    .execute(executor)
    .await?;
    Ok(res.rows_affected())
}
