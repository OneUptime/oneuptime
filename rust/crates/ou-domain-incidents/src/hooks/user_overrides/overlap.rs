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
    pub(super) policy_id: Option<String>,
    pub(super) starts_at: DateTime<Utc>,
    pub(super) ends_at: DateTime<Utc>,
}

/// A conflicting override, as the overlap check reads it.
#[derive(Debug, Clone)]
struct Conflict {
    id: Uuid,
    pub(super) away_user_id: Uuid,
    cover_user_id: Option<Uuid>,
    pub(super) policy_id: Option<Uuid>,
    pub(super) starts_at: DateTime<Utc>,
    pub(super) ends_at: DateTime<Utc>,
    created_at: Option<DateTime<Utc>>,
}

/// A row of the overlap check's read.
type ConflictRow = (
    Uuid,
    Uuid,
    Option<Uuid>,
    Option<Uuid>,
    DateTime<Utc>,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
);

impl Conflict {
    /// Which of two overlapping overrides is used first (`UserOverrideUtil.getPrecedence`):
    /// a policy's own before a global one, one that names who covers before a skip.
    fn precedence(&self) -> u8 {
        (if self.policy_id.is_some() { 0 } else { 2 }) + u8::from(self.cover_user_id.is_none())
    }
}

/// The override of the same person, in the same scope, that `candidate` overlaps - the one used
/// first where they overlap (`refuseOverlap`, `UserOverrideOverlap.compareUse`) - or none.
async fn overlap_of(pool: &PgPool, candidate: &OverrideTimes) -> Result<Option<Conflict>, DbError> {
    let (Ok(project), Ok(away)) = (
        Uuid::parse_str(&candidate.project_id),
        Uuid::parse_str(&candidate.away_user_id),
    ) else {
        return Ok(None);
    };
    let policy = candidate
        .policy_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok());
    let rows: Vec<ConflictRow> = sqlx::query_as(
        r#"SELECT "_id", "overrideUserId", "routeAlertsToUserId", "onCallDutyPolicyId",
               "startsAt", "endsAt", "createdAt"
           FROM "OnCallDutyPolicyUserOverride"
           WHERE "projectId" = $1 AND "overrideUserId" = $2
             AND "onCallDutyPolicyId" IS NOT DISTINCT FROM $3
             AND "startsAt" < $4 AND "endsAt" > $5
             AND ($6::uuid IS NULL OR "_id" <> $6)
             AND "deletedAt" IS NULL
           ORDER BY "startsAt" ASC, "createdAt" ASC
           LIMIT $7"#,
    )
    .bind(project)
    .bind(away)
    .bind(policy)
    .bind(candidate.ends_at)
    .bind(candidate.starts_at)
    .bind(candidate.id)
    .bind(OVERLAP_CONFLICTS_READ)
    .fetch_all(pool)
    .await
    .map_err(|err| DbError::Database(err.to_string()))?;
    let mut conflicts: Vec<Conflict> = rows
        .into_iter()
        .map(
            |(id, away_user_id, cover_user_id, policy_id, starts_at, ends_at, created_at)| {
                Conflict {
                    id,
                    away_user_id,
                    cover_user_id,
                    policy_id,
                    starts_at,
                    ends_at,
                    created_at,
                }
            },
        )
        .collect();
    conflicts.sort_by(|a, b| {
        a.precedence()
            .cmp(&b.precedence())
            .then(a.starts_at.cmp(&b.starts_at))
            .then(a.created_at.cmp(&b.created_at))
            .then(a.id.to_string().cmp(&b.id.to_string()))
    });
    Ok(conflicts.into_iter().next())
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
    let sentence = match (conflict.policy_id.is_some(), cover) {
        (true, Some(cover)) => {
            format!("{away} is already covered by {cover} on this policy from {from} to {until}.")
        }
        (true, None) => format!("{away} is already away on this policy from {from} to {until}, with the next person in the rotation covering."),
        (false, Some(cover)) => {
            format!("{away} is already covered by {cover} on every policy from {from} to {until}.")
        }
        (false, None) => format!("{away} is already away on every policy from {from} to {until}, with the next person in the rotation covering."),
    };
    format!("{sentence} {USER_OVERRIDE_CONFLICT_WHAT_TO_DO}")
}

/// Another active override that still covers the away person after a policy override is removed.
#[derive(Debug, Clone)]
pub(super) struct StillCovering {
    pub(super) cover_user_id: Option<Uuid>,
    pub(super) starts_at: DateTime<Utc>,
    pub(super) ends_at: DateTime<Utc>,
}

/// The override (global or on the same policy) with highest precedence that still covers
/// `removed`'s person during any time `removed` had left from `now` onward, or `None`.
pub(super) async fn still_covering_after_removal(
    pool: &PgPool,
    removed: &OverrideBefore,
    now: DateTime<Utc>,
) -> Option<StillCovering> {
    let from = removed.starts_at.max(now);
    if removed.ends_at <= from {
        return None;
    }
    let (Ok(project), Ok(away)) = (
        Uuid::parse_str(&removed.project_id),
        Uuid::parse_str(&removed.away_user_id),
    ) else {
        return None;
    };
    let policy = removed
        .policy_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok());
    let rows: Vec<ConflictRow> = sqlx::query_as(
        r#"SELECT "_id", "overrideUserId", "routeAlertsToUserId", "onCallDutyPolicyId",
               "startsAt", "endsAt", "createdAt"
           FROM "OnCallDutyPolicyUserOverride"
           WHERE "projectId" = $1 AND "overrideUserId" = $2
             AND ("onCallDutyPolicyId" IS NULL OR "onCallDutyPolicyId" = $3)
             AND "startsAt" < $4 AND "endsAt" > $5
             AND "_id" <> $6
             AND "deletedAt" IS NULL
           ORDER BY "startsAt" ASC, "createdAt" ASC
           LIMIT $7"#,
    )
    .bind(project)
    .bind(away)
    .bind(policy)
    .bind(removed.ends_at)
    .bind(from)
    .bind(removed.id)
    .bind(OVERLAP_CONFLICTS_READ)
    .fetch_all(pool)
    .await
    .ok()?;
    let mut conflicts: Vec<Conflict> = rows
        .into_iter()
        .map(
            |(id, away_user_id, cover_user_id, policy_id, starts_at, ends_at, created_at)| {
                Conflict {
                    id,
                    away_user_id,
                    cover_user_id,
                    policy_id,
                    starts_at,
                    ends_at,
                    created_at,
                }
            },
        )
        .collect();
    conflicts.sort_by(|a, b| {
        a.precedence()
            .cmp(&b.precedence())
            .then(a.starts_at.cmp(&b.starts_at))
            .then(a.created_at.cmp(&b.created_at))
            .then(a.id.to_string().cmp(&b.id.to_string()))
    });
    conflicts.into_iter().next().map(|found| StillCovering {
        cover_user_id: found.cover_user_id,
        starts_at: found.starts_at,
        ends_at: found.ends_at,
    })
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
