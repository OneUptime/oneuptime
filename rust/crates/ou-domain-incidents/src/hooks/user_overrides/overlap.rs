//! Time-window edit guards and overlap detection for user overrides
//! (`UserOverrideEdit`, `UserOverrideOverlap`).

use super::*;

/// The start of the minute `at` is in.
pub(super) fn start_of_minute(at: DateTime<Utc>) -> DateTime<Utc> {
    at.with_second(0)
        .and_then(|at| at.with_nanosecond(0))
        .unwrap_or(at)
}

/// Whether two moments are in the same minute (`UserOverrideEdit.isSameMinute`).
pub(super) fn is_same_minute(a: DateTime<Utc>, b: DateTime<Utc>) -> bool {
    start_of_minute(a) == start_of_minute(b)
}

/// The times an edit sends, as moments; a time it leaves out stays (`readTimesChange`).
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct TimesChange {
    pub(super) starts_at: Option<DateTime<Utc>>,
    pub(super) ends_at: Option<DateTime<Utc>>,
}

impl TimesChange {
    pub(super) fn of(data: &PgRow) -> Self {
        let at = |column: &str| {
            data.get(column)
                .filter(|value| !ou_model_hooks::js::is_falsy(Some(value)))
                .and_then(moment_of)
        };
        Self {
            starts_at: at("startsAt"),
            ends_at: at("endsAt"),
        }
    }
}

/// Why an edit of an override saved as `starts_at`..`ends_at` may not change its times at `now`
/// (`UserOverrideEdit.getRefusal`): an override over stays, a start that has passed stays, and
/// no time is moved to the past; a time sent within its saved minute is no move.
pub(super) fn edit_refusal(
    (starts_at, ends_at): (DateTime<Utc>, DateTime<Utc>),
    change: TimesChange,
    now: DateTime<Utc>,
) -> Option<&'static str> {
    if ends_at <= now {
        return Some(USER_OVERRIDE_ENDED_REFUSAL);
    }
    let earliest = start_of_minute(now);
    if let Some(start) = change
        .starts_at
        .filter(|at| !is_same_minute(*at, starts_at))
    {
        if starts_at <= now {
            return Some(USER_OVERRIDE_STARTED_REFUSAL);
        }
        if start < earliest {
            return Some(USER_OVERRIDE_START_IN_PAST_REFUSAL);
        }
    }
    if change
        .ends_at
        .filter(|at| !is_same_minute(*at, ends_at))
        .is_some_and(|end| end < earliest)
    {
        return Some(USER_OVERRIDE_END_IN_PAST_REFUSAL);
    }
    None
}

/// Whether new times hold any time the saved ones did not (`UserOverrideOverlap.addsTime`).
pub(super) fn adds_time(
    (saved_start, saved_end): (DateTime<Utc>, DateTime<Utc>),
    (next_start, next_end): (DateTime<Utc>, DateTime<Utc>),
) -> bool {
    if next_end <= next_start {
        return false;
    }
    if next_end <= saved_start || next_start >= saved_end {
        return true;
    }
    next_start < saved_start || next_end > saved_end
}

/// An override the overlap check weighs (`UserOverrideTimes`).
#[derive(Debug, Clone)]
pub(super) struct OverrideTimes {
    pub(super) id: Option<Uuid>,
    pub(super) project_id: String,
    pub(super) away_user_id: String,
    pub(super) scope: Scope,
    pub(super) starts_at: DateTime<Utc>,
    pub(super) ends_at: DateTime<Utc>,
}

/// An override in the way of another, or still there once one is gone.
#[derive(Debug, Clone)]
struct Conflict {
    id: Uuid,
    away_user_id: Uuid,
    cover_user_id: Option<Uuid>,
    schedule_id: Option<Uuid>,
    policy_id: Option<Uuid>,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
    created_at: Option<DateTime<Utc>>,
}

/// A row of the read of them, its columns in the order of [`Conflict`]'s.
type ConflictRow = (
    Uuid,
    Uuid,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
    DateTime<Utc>,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
);

impl From<ConflictRow> for Conflict {
    fn from(row: ConflictRow) -> Self {
        let (
            id,
            away_user_id,
            cover_user_id,
            schedule_id,
            policy_id,
            starts_at,
            ends_at,
            created_at,
        ) = row;
        Self {
            id,
            away_user_id,
            cover_user_id,
            schedule_id,
            policy_id,
            starts_at,
            ends_at,
            created_at,
        }
    }
}

impl Conflict {
    /// Which of two overlapping overrides is used first (`UserOverrideRecord::precedence`): a
    /// schedule's own, then a policy's, then a global one, and one that names who covers before a
    /// skip.
    fn precedence(&self) -> u8 {
        let scope = match (self.schedule_id, self.policy_id) {
            (Some(_), _) => 0,
            (None, Some(_)) => 2,
            (None, None) => 4,
        };
        scope + u8::from(self.cover_user_id.is_none())
    }
}

/// Which of a person's overrides are asked for: those on `schedule_id` and on `policy_id`, or on
/// neither where none is named - and, `with_wider`, those that apply there without naming it.
struct ConflictsAsked<'a> {
    project_id: &'a str,
    away_user_id: &'a str,
    schedule_id: Option<&'a str>,
    policy_id: Option<&'a str>,
    with_wider: bool,
    /// The time they share, from when to when.
    window: (DateTime<Utc>, DateTime<Utc>),
    /// The one asked for, which is not in its own way.
    besides: Option<Uuid>,
}

/// The override `asked` for that is used first where several are (`UserOverrideOverlap.compareUse`),
/// or none.
async fn first_of(pool: &PgPool, asked: &ConflictsAsked<'_>) -> Result<Option<Conflict>, DbError> {
    let id = |text: &str| Uuid::parse_str(text).ok();
    let (Some(project), Some(away)) = (id(asked.project_id), id(asked.away_user_id)) else {
        return Ok(None);
    };
    let (from, until) = asked.window;
    let rows: Vec<ConflictRow> = sqlx::query_as(
        r#"SELECT "_id", "overrideUserId", "routeAlertsToUserId", "onCallDutyPolicyScheduleId",
               "onCallDutyPolicyId", "startsAt", "endsAt", "createdAt"
           FROM "OnCallDutyPolicyUserOverride"
           WHERE "projectId" = $1 AND "overrideUserId" = $2
             AND ("onCallDutyPolicyId" IS NOT DISTINCT FROM $3
                  OR ($9 AND "onCallDutyPolicyId" IS NULL))
             AND ("onCallDutyPolicyScheduleId" IS NOT DISTINCT FROM $4
                  OR ($9 AND "onCallDutyPolicyScheduleId" IS NULL))
             AND "startsAt" < $5 AND "endsAt" > $6
             AND ($7::uuid IS NULL OR "_id" <> $7)
             AND "deletedAt" IS NULL
           ORDER BY "startsAt" ASC, "createdAt" ASC
           LIMIT $8"#,
    )
    .bind(project)
    .bind(away)
    .bind(asked.policy_id.and_then(id))
    .bind(asked.schedule_id.and_then(id))
    .bind(until)
    .bind(from)
    .bind(asked.besides)
    .bind(OVERLAP_CONFLICTS_READ)
    .bind(asked.with_wider)
    .fetch_all(pool)
    .await
    .map_err(|err| DbError::Database(err.to_string()))?;
    let mut conflicts: Vec<Conflict> = rows.into_iter().map(Conflict::from).collect();
    conflicts.sort_by(|a, b| {
        a.precedence()
            .cmp(&b.precedence())
            .then(a.starts_at.cmp(&b.starts_at))
            .then(a.created_at.cmp(&b.created_at))
            .then(a.id.to_string().cmp(&b.id.to_string()))
    });
    Ok(conflicts.into_iter().next())
}

/// The override of the same person, in the same scope, that `candidate` overlaps
/// (`refuseOverlap`), or none.
async fn overlap_of(pool: &PgPool, candidate: &OverrideTimes) -> Result<Option<Conflict>, DbError> {
    let asked = ConflictsAsked {
        project_id: &candidate.project_id,
        away_user_id: &candidate.away_user_id,
        schedule_id: candidate.scope.schedule_id(),
        policy_id: candidate.scope.policy_id(),
        with_wider: false,
        window: (candidate.starts_at, candidate.ends_at),
        besides: candidate.id,
    };
    first_of(pool, &asked).await
}

/// A person as `name_in_project` reads them: their name and address, whether they are a member
/// of the project, and the name and address their oldest open invitation was sent to.
type PersonInProject = (
    Option<String>,
    Option<String>,
    bool,
    Option<String>,
    Option<String>,
);

/// A person, as a refusal names them (`PendingInviteeProfiles.getNameInProject`): someone only
/// invited by the name typed for them, else their address; a member by their name, else their
/// address; none for somebody who has neither, or cannot be read.
pub(in crate::hooks) async fn name_in_project(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
) -> Option<String> {
    let row: Option<PersonInProject> =
        sqlx::query_as(
            r#"SELECT u."name", u."email",
                   EXISTS (SELECT 1 FROM "TeamMember" m WHERE m."projectId" = $1 AND m."userId" = u."_id"
                       AND m."hasAcceptedInvitation" = true AND m."deletedAt" IS NULL),
                   (SELECT m."inviteeName" FROM "TeamMember" m WHERE m."projectId" = $1 AND m."userId" = u."_id"
                       AND COALESCE(m."hasAcceptedInvitation", false) = false AND m."deletedAt" IS NULL
                       ORDER BY m."createdAt" ASC LIMIT 1),
                   (SELECT m."inviteeEmail" FROM "TeamMember" m WHERE m."projectId" = $1 AND m."userId" = u."_id"
                       AND COALESCE(m."hasAcceptedInvitation", false) = false AND m."deletedAt" IS NULL
                       ORDER BY m."createdAt" ASC LIMIT 1)
               FROM "User" u WHERE u."_id" = $2"#,
        )
        .bind(project_id)
        .bind(user_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
    let (name, email, is_member, invitee_name, invitee_email) = row?;
    let trim = |value: Option<String>| {
        value
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty())
    };
    let email = trim(email);
    if !is_member && (invitee_name.is_some() || invitee_email.is_some()) {
        trim(invitee_name).or(trim(invitee_email)).or(email)
    } else {
        trim(name).or(email)
    }
}

/// The refusal of an override that overlaps `conflict` (`getOverlapRefusal`): who is away, who
/// covers them in it, and when - in the caller's own time zone and clock, or in UTC - then what
/// to do about it.
async fn overlap_refusal(pool: &PgPool, conflict: &Conflict, props: &InteractionProps) -> String {
    let project = props
        .tenant_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok())
        .unwrap_or_default();
    let somebody = || "Someone else".to_string();
    let away = name_in_project(pool, project, conflict.away_user_id).await;
    let away = away.unwrap_or_else(somebody);
    let cover = match conflict.cover_user_id {
        Some(cover) => {
            let cover = name_in_project(pool, project, cover).await;
            Some(cover.unwrap_or_else(somebody))
        }
        None => None,
    };
    let caller: Option<(Option<String>, Option<String>)> = match props
        .user_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok())
    {
        Some(user) => {
            sqlx::query_as(r#"SELECT "timezone", "clockFormat" FROM "User" WHERE "_id" = $1"#)
                .bind(user)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten()
        }
        None => None,
    };
    let (timezone, clock) = caller.unwrap_or_default();
    let timezone = timezone
        .filter(|zone| !zone.trim().is_empty())
        .unwrap_or_else(|| "UTC".to_string());
    let twelve_hour = props.user_id.is_none() || prefers_twelve_hour(clock.as_deref());
    let when = |at: DateTime<Utc>| {
        dates_in_timezones(at, &[timezone.as_str()], twelve_hour)
            .into_iter()
            .next()
            .unwrap_or_default()
    };
    let (from, until) = (when(conflict.starts_at), when(conflict.ends_at));
    let place = match (conflict.schedule_id, conflict.policy_id) {
        (Some(_), _) => "this schedule",
        (None, Some(_)) => "this policy",
        (None, None) => "every policy",
    };
    let sentence = match cover {
        Some(cover) => {
            format!("{away} is already covered by {cover} on {place} from {from} to {until}.")
        }
        None => format!("{away} is already away on {place} from {from} to {until}, with the next person in the rotation covering."),
    };
    format!("{sentence} {USER_OVERRIDE_CONFLICT_WHAT_TO_DO}")
}

/// Another active override that still covers the away person once one is removed.
#[derive(Debug, Clone)]
pub(super) struct StillCovering {
    pub(super) cover_user_id: Option<Uuid>,
    pub(super) starts_at: DateTime<Utc>,
    pub(super) ends_at: DateTime<Utc>,
}

/// The override that still covers `removed`'s person where `removed` did, in what `policy_id`
/// pages, during any time it had left from `now` onward: another on the same schedule, one on the
/// policy, or a global one, whichever is used first. `None` when nothing does.
pub(super) async fn still_covering_after_removal(
    pool: &PgPool,
    removed: &OverrideBefore,
    policy_id: &str,
    now: DateTime<Utc>,
) -> Option<StillCovering> {
    let from = removed.starts_at.max(now);
    if removed.ends_at <= from {
        return None;
    }
    let asked = ConflictsAsked {
        project_id: &removed.project_id,
        away_user_id: &removed.away_user_id,
        schedule_id: removed.scope.schedule_id(),
        policy_id: Some(policy_id),
        with_wider: true,
        window: (from, removed.ends_at),
        besides: Some(removed.id),
    };
    let found = first_of(pool, &asked).await.ok()??;
    Some(StillCovering {
        cover_user_id: found.cover_user_id,
        starts_at: found.starts_at,
        ends_at: found.ends_at,
    })
}

/// The names of the schedules `policy_id` pages through that have an override of their own for the
/// person of `entry`, during any of the time it has left: it comes first there.
pub(super) async fn schedules_overridden(
    pool: &PgPool,
    entry: &OverrideBefore,
    policy_id: &str,
) -> Result<Vec<String>, sqlx::Error> {
    let id = |text: &str| Uuid::parse_str(text).ok();
    sqlx::query_scalar(
        r#"SELECT DISTINCT s."name"
           FROM "OnCallDutyPolicyUserOverride" o
           JOIN "OnCallDutyPolicySchedule" s
             ON s."_id" = o."onCallDutyPolicyScheduleId" AND s."deletedAt" IS NULL
           JOIN "OnCallDutyPolicyEscalationRuleSchedule" paged
             ON paged."onCallDutyPolicyScheduleId" = s."_id" AND paged."onCallDutyPolicyId" = $3
            AND paged."deletedAt" IS NULL
           WHERE o."projectId" = $1 AND o."overrideUserId" = $2 AND o."deletedAt" IS NULL
             AND o."startsAt" < $5 AND o."endsAt" > GREATEST($4, NOW())
           ORDER BY s."name""#,
    )
    .bind(id(&entry.project_id))
    .bind(id(&entry.away_user_id))
    .bind(id(policy_id))
    .bind(entry.starts_at)
    .bind(entry.ends_at)
    .fetch_all(pool)
    .await
}

/// Refuses `candidate` when another override of the same person in the same scope overlaps it.
pub(super) async fn refuse_overlap(
    pool: &PgPool,
    candidate: &OverrideTimes,
    props: &InteractionProps,
) -> Result<(), DbError> {
    match overlap_of(pool, candidate).await? {
        Some(conflict) => Err(DbError::BadData(
            overlap_refusal(pool, &conflict, props).await,
        )),
        None => Ok(()),
    }
}
