//! Who a policy's escalation levels reach right now, read as a test of the policy reads them
//! (`OnCallTestPageService.readFirstLevel`, `readEscalationRules` and `readLevel`, and
//! `WhoIsToldService.readLaterLevels`), without paging anybody: each level's people, each
//! team's accepted members and whoever is on call in its schedules - a user override sending a
//! person's page to who covers them, or skipping them while they are away - nobody twice, each
//! with what brought the page to them, and the targets that reach nobody, with why.

use super::targets::{NotPaged, ReachedThrough};
use crate::schedule_math::{
    schedule_on_call_hours, LayerInput, ScheduleResolution, UserOverrideRecord,
    ON_CALL_HOURS_SETTLE_SECONDS,
};
use crate::state::{DomainError, IncidentsDomainState};
use chrono::{DateTime, Duration, Utc};
use sqlx::{PgPool, Row};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// How many rows of a kind are read for a project (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;

/// How far ahead a schedule's on-call hours are looked for (`ON_CALL_HOURS_LOOKAHEAD_DAYS`).
const ON_CALL_HOURS_LOOKAHEAD_DAYS: i64 = 62;

/// Somebody a level pages, and why them (`PolicyLevelTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LevelTarget {
    /// Who, by id.
    pub user_id: String,
    /// What brings the page to them; `None` for one the level names themselves.
    pub reached_through: Option<ReachedThrough>,
}

/// Who one level pages right now (`PolicyLevel`): the people, in the order it pages them, and
/// why each of its targets that reaches nobody does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Level {
    /// The people, each once.
    pub targets: Vec<LevelTarget>,
    /// Why each target that reaches nobody does.
    pub not_paged: Vec<NotPaged>,
}

/// A policy's first level, and how many levels it has (`readFirstLevel`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FirstLevel {
    /// Who it pages.
    pub level: Level,
    /// How many escalation rules the policy has.
    pub level_count: usize,
}

/// A level after the first (`LaterLevel`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaterLevel {
    /// Its place: 2 and up.
    pub order: i64,
    /// How many minutes the level before it waits for an answer.
    pub escalate_after_in_minutes: Option<i64>,
    /// Who it pages.
    pub level: Level,
}

/// One escalation rule of a policy: its id, its place, and how long it waits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EscalationRuleRow {
    /// Its id.
    pub id: String,
    /// Its place, when it has one.
    pub order: Option<i64>,
    /// How many minutes it waits for an answer before the next one is paged.
    pub escalate_after_in_minutes: Option<i64>,
}

fn failed(what: &'static str) -> impl FnOnce(sqlx::Error) -> DomainError {
    move |error| DomainError::Internal(format!("Who is told could not read {what}: {error}"))
}

fn uuid(id: &str) -> Option<Uuid> {
    Uuid::parse_str(id.trim()).ok()
}

/// A policy's escalation rules, in order of place (`readEscalationRules`).
pub async fn read_escalation_rules(
    pool: &PgPool,
    project: Uuid,
    policy: Uuid,
) -> Result<Vec<EscalationRuleRow>, DomainError> {
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS "id", "order", "escalateAfterInMinutes"
           FROM "OnCallDutyPolicyEscalationRule"
           WHERE "projectId" = $1 AND "onCallDutyPolicyId" = $2 AND "deletedAt" IS NULL
           ORDER BY "order" ASC, "_id" ASC
           LIMIT $3"#,
    )
    .bind(project)
    .bind(policy)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    .map_err(failed("the escalation rules"))?;
    Ok(rows
        .iter()
        .map(|row| EscalationRuleRow {
            id: row
                .try_get::<Option<String>, _>("id")
                .ok()
                .flatten()
                .unwrap_or_default(),
            order: row
                .try_get::<Option<i32>, _>("order")
                .ok()
                .flatten()
                .map(i64::from),
            escalate_after_in_minutes: row
                .try_get::<Option<i32>, _>("escalateAfterInMinutes")
                .ok()
                .flatten()
                .map(i64::from),
        })
        .collect())
}

/// A policy's levels in order, each once, leaving out any without a place: by place, and those
/// that share one by id (`sortOnCallPolicyLevels`).
pub fn sort_policy_levels(levels: &[EscalationRuleRow]) -> Vec<&EscalationRuleRow> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut kept: Vec<&EscalationRuleRow> = levels
        .iter()
        .filter(|level| {
            let key = level.id.to_lowercase();
            if level.order.is_none() || (!key.is_empty() && seen.contains(&key)) {
                return false;
            }
            if !key.is_empty() {
                seen.insert(key);
            }
            true
        })
        .collect();
    kept.sort_by(|left, right| match left.order.cmp(&right.order) {
        Ordering::Equal => left.id.to_lowercase().cmp(&right.id.to_lowercase()),
        other => other,
    });
    kept
}

/// An escalation rule after a policy's first, before whom it pages is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaterRule {
    /// Its id.
    pub id: String,
    /// The place it is at, or its turn when it has none.
    pub order: i64,
    /// How many minutes the rule before it waits for an answer.
    pub escalate_after_in_minutes: Option<i64>,
}

/// The levels after a policy's first, as `readLaterLevels` takes them: the rules by place, one
/// without a place last, each but the first with how long the one before it waits.
pub fn later_levels_of(rules: &[EscalationRuleRow]) -> Vec<LaterRule> {
    let mut sorted: Vec<&EscalationRuleRow> = rules.iter().collect();
    // A stable sort, as JavaScript's.
    sorted.sort_by_key(|rule| rule.order.unwrap_or(i64::MAX));
    let before = sorted.iter();
    sorted
        .iter()
        .enumerate()
        .skip(1)
        .zip(before)
        .filter(|((_, rule), _)| !rule.id.is_empty())
        .map(|((index, rule), before)| {
            let turn = i64::try_from(index).unwrap_or(i64::MAX).saturating_add(1);
            LaterRule {
                id: rule.id.clone(),
                order: rule.order.unwrap_or(turn),
                escalate_after_in_minutes: before.escalate_after_in_minutes,
            }
        })
        .collect()
}

/// Who a policy's first level pages right now, and how many levels it has
/// (`readFirstLevel`): its first is the one at the lowest place, which need not be 1.
pub async fn read_first_level(
    reader: &mut LevelReader<'_>,
    policy: Uuid,
    rules: &[EscalationRuleRow],
) -> Result<FirstLevel, DomainError> {
    let level_count = rules.len();
    let first = sort_policy_levels(rules)
        .first()
        .and_then(|rule| Some((uuid(&rule.id)?, rule.order.unwrap_or(1))));
    let Some((first, order)) = first else {
        return Ok(FirstLevel {
            level: Level {
                targets: Vec::new(),
                not_paged: vec![NotPaged::PolicyHasNoLevels],
            },
            level_count,
        });
    };
    Ok(FirstLevel {
        level: reader.read_level(policy, first, order).await?,
        level_count,
    })
}

/// A user override in force that decides what happens to a person's pages (`AwayOverride`):
/// who covers them, none while they are skipped, and when it ends.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AwayOverride {
    cover_user_id: Option<String>,
    ends_at: DateTime<Utc>,
}

/// One override as `getAwayOverride` reads it.
#[derive(Debug, Clone)]
struct OverrideRow {
    id: String,
    record: UserOverrideRecord,
    created_at: Option<DateTime<Utc>>,
}

/// Of a person's overrides in force, the one that decides (`pickAwayOverride`): never another
/// policy's own; then the one that names who covers over a skip, the policy's own over a global
/// one, the one that starts first, the one added first (`UserOverrideOverlap.compareUse`).
fn pick_away_override(overrides: &[OverrideRow], policy: &str) -> Option<AwayOverride> {
    let mut theirs: Vec<&OverrideRow> = overrides
        .iter()
        .filter(|row| {
            row.record
                .on_call_duty_policy_id
                .as_deref()
                .filter(|id| !id.is_empty())
                .is_none_or(|id| id.eq_ignore_ascii_case(policy))
        })
        .collect();
    theirs.sort_by(|a, b| {
        a.record
            .precedence()
            .cmp(&b.record.precedence())
            .then(a.record.starts_at.cmp(&b.record.starts_at))
            .then(
                a.created_at
                    .map_or(0, |at| at.timestamp_millis())
                    .cmp(&b.created_at.map_or(0, |at| at.timestamp_millis())),
            )
            .then(a.id.to_lowercase().cmp(&b.id.to_lowercase()))
    });
    theirs.first().map(|winner| AwayOverride {
        cover_user_id: winner
            .record
            .route_alerts_to_user_id
            .clone()
            .filter(|id| !id.is_empty()),
        ends_at: winner.record.ends_at,
    })
}

/// When the hours of a schedule nobody is on call in begin, while it is in its off hours at `at`
/// (`ScheduleOnCallHours.getOffHoursAt`): it covers only its layers' active hours, and they
/// begin later - within the days paging looks ahead. The first seconds of the hours count as
/// off hours until they settle. `None` while it is not in its off hours.
pub fn off_hours_until(
    covers_only_active_hours: bool,
    layers: &[LayerInput],
    at: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    if !covers_only_active_hours || layers.is_empty() {
        return None;
    }
    let from = at - Duration::seconds(60);
    let until = at
        .checked_add_signed(Duration::days(ON_CALL_HOURS_LOOKAHEAD_DAYS))
        .unwrap_or(DateTime::<Utc>::MAX_UTC);
    let windows = schedule_on_call_hours(layers, from, until);
    let millis = |moment: DateTime<Utc>| moment.timestamp_millis();
    if let Some((start, end)) = windows
        .iter()
        .find(|(start, end)| *start <= at && at < *end)
    {
        let settled_at = *start + Duration::seconds(ON_CALL_HOURS_SETTLE_SECONDS);
        // Hours that began seconds ago: nobody may be on call yet.
        let is_settling = millis(*start) > millis(from) && at < settled_at && settled_at < *end;
        return is_settling.then_some(settled_at);
    }
    // The next start after `at` (`getNextStart`).
    windows
        .iter()
        .map(|(start, _)| *start)
        .filter(|start| millis(*start) > millis(at))
        .min()
}

/// A schedule's layers as a level reads them (`getScheduleLayerProps`): the people in them who
/// still have an account, and whether it covers only its layers' active hours.
#[derive(Debug, Clone)]
struct ScheduleLayers {
    project_id: String,
    layers: Vec<LayerInput>,
    covers_only_active_hours: bool,
}

/// A schedule an escalation rule pages: its id, its name, and whether the rule pages who is next
/// in its rotation instead of who is on call.
type ScheduleOfRule = (Option<String>, Option<String>, Option<bool>);

/// Reads levels for one resolve, each schedule's layers and each project's overrides once
/// (`ScheduleLayerReads`).
pub struct LevelReader<'a> {
    pool: &'a PgPool,
    state: &'a IncidentsDomainState,
    project: Uuid,
    now: DateTime<Utc>,
    schedules: HashMap<String, Option<ScheduleLayers>>,
    overrides: HashMap<String, Vec<UserOverrideRecord>>,
}

impl std::fmt::Debug for LevelReader<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LevelReader")
            .field("project", &self.project)
            .field("now", &self.now)
            .finish_non_exhaustive()
    }
}

impl<'a> LevelReader<'a> {
    /// A reader of the levels of `project`'s policies as they stand at `now`.
    pub fn new(
        pool: &'a PgPool,
        state: &'a IncidentsDomainState,
        project: Uuid,
        now: DateTime<Utc>,
    ) -> Self {
        Self {
            pool,
            state,
            project,
            now,
            schedules: HashMap::new(),
            overrides: HashMap::new(),
        }
    }

    /// A schedule's layers, read once.
    async fn schedule(&mut self, schedule_id: &str) -> Result<Option<ScheduleLayers>, DomainError> {
        let key = schedule_id.to_lowercase();
        if let Some(known) = self.schedules.get(&key) {
            return Ok(known.clone());
        }
        let read = match self.state.oncall_store.get_schedule(&key).await? {
            None => None,
            Some(schedule) => {
                let mut layers = self
                    .state
                    .escalation_engine
                    .build_layer_inputs(&schedule)
                    .await?;
                let listed: Vec<Uuid> = layers
                    .iter()
                    .flat_map(|layer| layer.users.iter())
                    .filter_map(|user| uuid(user))
                    .collect::<HashSet<_>>()
                    .into_iter()
                    .collect();
                let existing: HashSet<String> = if listed.is_empty() {
                    HashSet::new()
                } else {
                    sqlx::query_scalar::<_, String>(
                        r#"SELECT "_id"::text FROM "User" WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
                    )
                    .bind(&listed)
                    .fetch_all(self.pool)
                    .await
                    .map_err(failed("the people in the on-call schedules"))?
                    .into_iter()
                    .collect()
                };
                for layer in &mut layers {
                    layer
                        .users
                        .retain(|user| existing.contains(&user.to_ascii_lowercase()));
                }
                Some(ScheduleLayers {
                    project_id: schedule.project_id.clone(),
                    layers,
                    covers_only_active_hours: schedule.covers_only_active_hours,
                })
            }
        };
        self.schedules.insert(key, read.clone());
        Ok(read)
    }

    /// The user overrides of a schedule's project, read once.
    async fn schedule_overrides(
        &mut self,
        project_id: &str,
    ) -> Result<Vec<UserOverrideRecord>, DomainError> {
        let key = project_id.to_lowercase();
        if let Some(known) = self.overrides.get(&key) {
            return Ok(known.clone());
        }
        let found: Vec<UserOverrideRecord> = self
            .state
            .oncall_store
            .list_overrides(project_id)
            .await?
            .into_iter()
            .map(|stored| stored.record)
            .collect();
        self.overrides.insert(key, found.clone());
        Ok(found)
    }

    /// The overrides in force at `now` of each of `people` that decide what happens to their
    /// pages through `policy` (`getAwayOverrides`), by the person's lower-cased id.
    async fn away_overrides(
        &self,
        people: &[Uuid],
        policy: Uuid,
    ) -> Result<HashMap<String, AwayOverride>, DomainError> {
        if people.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = sqlx::query(
            r#"SELECT "_id"::text AS "id", "overrideUserId"::text AS "overrideUserId",
                      "routeAlertsToUserId"::text AS "routeAlertsToUserId",
                      "onCallDutyPolicyId"::text AS "onCallDutyPolicyId",
                      "startsAt", "endsAt", "createdAt"
               FROM "OnCallDutyPolicyUserOverride"
               WHERE "overrideUserId" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL
                 AND ("onCallDutyPolicyId" = $3 OR "onCallDutyPolicyId" IS NULL)
                 AND "startsAt" <= $4 AND "endsAt" >= $4"#,
        )
        .bind(people)
        .bind(self.project)
        .bind(policy)
        .bind(self.now)
        .fetch_all(self.pool)
        .await
        .map_err(failed("the user overrides"))?;
        let mut by_person: HashMap<String, Vec<OverrideRow>> = HashMap::new();
        for row in &rows {
            let text = |column: &str| row.try_get::<Option<String>, _>(column).ok().flatten();
            let (Some(person), Some(starts_at), Some(ends_at)) = (
                text("overrideUserId"),
                row.try_get::<Option<DateTime<Utc>>, _>("startsAt")
                    .ok()
                    .flatten(),
                row.try_get::<Option<DateTime<Utc>>, _>("endsAt")
                    .ok()
                    .flatten(),
            ) else {
                continue;
            };
            by_person
                .entry(person.to_lowercase())
                .or_default()
                .push(OverrideRow {
                    id: text("id").unwrap_or_default(),
                    record: UserOverrideRecord {
                        override_user_id: person,
                        route_alerts_to_user_id: text("routeAlertsToUserId"),
                        on_call_duty_policy_id: text("onCallDutyPolicyId"),
                        starts_at,
                        ends_at,
                    },
                    created_at: row
                        .try_get::<Option<DateTime<Utc>>, _>("createdAt")
                        .ok()
                        .flatten(),
                });
        }
        let policy = policy.to_string();
        Ok(by_person
            .into_iter()
            .filter_map(|(person, overrides)| {
                pick_away_override(&overrides, &policy).map(|away| (person, away))
            })
            .collect())
    }

    /// The accepted members of a team who still have an account, each once
    /// (`TeamMemberService.getUsersInTeams` with `acceptedOnly`).
    async fn team_members(&self, team: Uuid) -> Result<Vec<String>, DomainError> {
        let rows: Vec<String> = sqlx::query_scalar(
            r#"SELECT m."userId"::text
               FROM "TeamMember" m
               JOIN "User" u ON u."_id" = m."userId" AND u."deletedAt" IS NULL
               WHERE m."teamId" = $1 AND m."hasAcceptedInvitation" = TRUE AND m."deletedAt" IS NULL
               ORDER BY m."createdAt" ASC, m."_id" ASC"#,
        )
        .bind(team)
        .fetch_all(self.pool)
        .await
        .map_err(failed("the members of a team"))?;
        let mut members: Vec<String> = Vec::new();
        for id in rows {
            if !members.contains(&id) {
                members.push(id);
            }
        }
        Ok(members)
    }

    /// Who of `people` is a member of the project: an accepted member of one of its teams
    /// (`ProjectMembership.getMemberUserIds`), by lower-cased id.
    async fn project_members(&self, people: &[String]) -> Result<HashSet<String>, DomainError> {
        let ids: Vec<Uuid> = people.iter().filter_map(|id| uuid(id)).collect();
        if ids.is_empty() {
            return Ok(HashSet::new());
        }
        Ok(sqlx::query_scalar::<_, String>(
            r#"SELECT DISTINCT "userId"::text
               FROM "TeamMember"
               WHERE "projectId" = $1 AND "userId" = ANY($2) AND "hasAcceptedInvitation" = TRUE
                 AND "deletedAt" IS NULL"#,
        )
        .bind(self.project)
        .bind(&ids)
        .fetch_all(self.pool)
        .await
        .map_err(failed("who is a member of the project"))?
        .into_iter()
        .map(|id| id.to_lowercase())
        .collect())
    }

    /// What a level is to say of people it does not page itself: their names as the project's
    /// people read them (`readName`), by lower-cased id. Somebody only invited to the project is
    /// called by the name typed for them, else by the address they were invited at, never by
    /// their account's own name, which the project does not see until they join.
    async fn names_in_project(
        &self,
        people: &HashSet<String>,
    ) -> Result<HashMap<String, String>, DomainError> {
        let ids: Vec<Uuid> = people.iter().filter_map(|id| uuid(id)).collect();
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows: Vec<(String, Option<String>)> = sqlx::query_as(
            r#"SELECT u."_id"::text,
                      CASE WHEN i."isOnlyInvited"
                           THEN COALESCE(i."name", i."email", NULLIF(BTRIM(u."email"), ''))
                           ELSE COALESCE(NULLIF(BTRIM(u."name"), ''), NULLIF(BTRIM(u."email"), ''))
                      END
               FROM "User" u
               LEFT JOIN LATERAL (
                 SELECT COALESCE(BOOL_AND(m."hasAcceptedInvitation" IS NOT TRUE), false)
                          AS "isOnlyInvited",
                        (ARRAY_AGG(BTRIM(m."inviteeName") ORDER BY m."createdAt" DESC)
                          FILTER (WHERE BTRIM(m."inviteeName") <> ''))[1] AS "name",
                        (ARRAY_AGG(BTRIM(m."inviteeEmail") ORDER BY m."createdAt" DESC)
                          FILTER (WHERE BTRIM(m."inviteeEmail") <> ''))[1] AS "email"
                 FROM "TeamMember" m
                 WHERE m."projectId" = $2 AND m."userId" = u."_id" AND m."deletedAt" IS NULL
               ) i ON true
               WHERE u."_id" = ANY($1) AND u."deletedAt" IS NULL"#,
        )
        .bind(&ids)
        .bind(self.project)
        .fetch_all(self.pool)
        .await
        .map_err(failed("the names of people an escalation rule pages"))?;
        Ok(rows
            .into_iter()
            .filter_map(|(id, name)| Some((id.to_lowercase(), name?)))
            .collect())
    }

    /// Who the schedules of an escalation rule bring a page to right now, as each says it
    /// itself, its user overrides applied; and why each that brings it to nobody does.
    async fn read_schedules(
        &mut self,
        policy: Uuid,
        schedules: &[ScheduleOfRule],
        not_paged: &mut Vec<NotPaged>,
    ) -> Result<Vec<LevelTarget>, DomainError> {
        let mut targets = Vec::new();
        let policy_text = policy.to_string();
        for (schedule_id, name, next_in_rotation) in schedules {
            let Some(schedule_id) = schedule_id.as_deref().filter(|id| !id.is_empty()) else {
                continue;
            };
            let name = name.clone().unwrap_or_default();
            let read = self.schedule(schedule_id).await?;
            let layers = read
                .as_ref()
                .map(|read| read.layers.as_slice())
                .unwrap_or_default();
            let overrides = match &read {
                Some(read) if !layers.is_empty() => {
                    self.schedule_overrides(&read.project_id).await?
                }
                _ => Vec::new(),
            };
            if next_in_rotation.unwrap_or(false) {
                let next = (!layers.is_empty())
                    .then(|| {
                        ScheduleResolution::next_in_rotation_user(
                            layers,
                            &overrides,
                            Some(&policy_text),
                            self.now,
                        )
                    })
                    .flatten();
                match next {
                    Some(user_id) => targets.push(LevelTarget {
                        user_id,
                        reached_through: ReachedThrough::ScheduleNextInRotation(name).if_named(),
                    }),
                    None => not_paged.push(NotPaged::NobodyNextInRotation(name)),
                }
                continue;
            }
            let on_call = (!layers.is_empty())
                .then(|| {
                    ScheduleResolution::current_on_call_user(
                        layers,
                        &overrides,
                        Some(&policy_text),
                        self.now,
                    )
                })
                .flatten();
            match on_call {
                Some(user_id) => targets.push(LevelTarget {
                    user_id,
                    reached_through: ReachedThrough::Schedule(name).if_named(),
                }),
                None => {
                    // Nobody is meant to be on call in its off hours (#12654).
                    let begins_at = read.as_ref().and_then(|read| {
                        off_hours_until(read.covers_only_active_hours, &read.layers, self.now)
                    });
                    not_paged.push(match begins_at {
                        Some(begins_at) => NotPaged::OffHours(name, begins_at),
                        None => NotPaged::NobodyOnCall(name),
                    });
                }
            }
        }
        Ok(targets)
    }

    /// Who the level at `order` of a policy pages right now (`readLevel`): its people, each
    /// team's accepted members and whoever is on call in its schedules - a user override sending
    /// a person's page to who covers them, or skipping them while they are away - and nobody
    /// twice; with why each target that reaches nobody does.
    pub async fn read_level(
        &mut self,
        policy: Uuid,
        rule: Uuid,
        order: i64,
    ) -> Result<Level, DomainError> {
        struct Candidate {
            target: LevelTarget,
            applies_override: bool,
        }
        let mut not_paged: Vec<NotPaged> = Vec::new();
        let mut candidates: Vec<Candidate> = Vec::new();

        let teams: Vec<(Option<Uuid>, Option<String>)> = sqlx::query_as(
            r#"SELECT r."teamId", t."name"
               FROM "OnCallDutyPolicyEscalationRuleTeam" r
               LEFT JOIN "Team" t ON t."_id" = r."teamId" AND t."deletedAt" IS NULL
               WHERE r."onCallDutyPolicyEscalationRuleId" = $1 AND r."deletedAt" IS NULL
               ORDER BY r."createdAt" ASC, r."_id" ASC LIMIT $2"#,
        )
        .bind(rule)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(self.pool)
        .await
        .map_err(failed("the teams of an escalation rule"))?;
        for (team, name) in &teams {
            let Some(team) = team else {
                continue;
            };
            let name = name.clone().unwrap_or_default();
            let members = self.team_members(*team).await?;
            if members.is_empty() {
                not_paged.push(NotPaged::TeamHasNoMembers(name));
                continue;
            }
            candidates.extend(members.into_iter().map(|user_id| Candidate {
                target: LevelTarget {
                    user_id,
                    reached_through: ReachedThrough::Team(name.clone()).if_named(),
                },
                applies_override: true,
            }));
        }

        let users: Vec<Option<String>> = sqlx::query_scalar(
            r#"SELECT "userId"::text FROM "OnCallDutyPolicyEscalationRuleUser"
               WHERE "onCallDutyPolicyEscalationRuleId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC LIMIT $2"#,
        )
        .bind(rule)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(self.pool)
        .await
        .map_err(failed("the people of an escalation rule"))?;
        candidates.extend(users.iter().flatten().map(|user_id| Candidate {
            target: LevelTarget {
                user_id: user_id.clone(),
                reached_through: None,
            },
            applies_override: true,
        }));

        let schedules: Vec<ScheduleOfRule> = sqlx::query_as(
            r#"SELECT r."onCallDutyPolicyScheduleId"::text, s."name", r."pageNextInRotation"
               FROM "OnCallDutyPolicyEscalationRuleSchedule" r
               LEFT JOIN "OnCallDutyPolicySchedule" s
                 ON s."_id" = r."onCallDutyPolicyScheduleId" AND s."deletedAt" IS NULL
               WHERE r."onCallDutyPolicyEscalationRuleId" = $1 AND r."deletedAt" IS NULL
               ORDER BY r."createdAt" ASC, r."_id" ASC LIMIT $2"#,
        )
        .bind(rule)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(self.pool)
        .await
        .map_err(failed("the schedules of an escalation rule"))?;
        // The schedules applied their overrides already.
        candidates.extend(
            self.read_schedules(policy, &schedules, &mut not_paged)
                .await?
                .into_iter()
                .map(|target| Candidate {
                    target,
                    applies_override: false,
                }),
        );

        let overridden: Vec<Uuid> = candidates
            .iter()
            .filter(|candidate| candidate.applies_override)
            .filter_map(|candidate| uuid(&candidate.target.user_id))
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let away = self.away_overrides(&overridden, policy).await?;
        // Who is paged, and who covers for them: whether they are members is asked of these.
        let after_overrides: Vec<String> = candidates
            .iter()
            .flat_map(|candidate| {
                let their_own = &candidate.target.user_id;
                match away
                    .get(&their_own.to_lowercase())
                    .filter(|_| candidate.applies_override)
                {
                    Some(away) => away
                        .cover_user_id
                        .iter()
                        .flat_map(|cover| [cover.clone(), their_own.clone()])
                        .collect(),
                    None => vec![their_own.clone()],
                }
            })
            .collect();
        let members = self.project_members(&after_overrides).await?;
        let named: HashSet<String> = away
            .keys()
            .cloned()
            .chain(
                after_overrides
                    .iter()
                    .map(|id| id.to_lowercase())
                    .filter(|id| !members.contains(id)),
            )
            .collect();
        let names = self.names_in_project(&named).await?;
        let name_of = |id: &str| names.get(&id.to_lowercase()).cloned().unwrap_or_default();

        let mut seen: HashSet<String> = HashSet::new();
        // Whom a line says nothing reaches: named twice, by a team and themselves, once.
        let mut said: HashSet<String> = HashSet::new();
        let mut targets: Vec<LevelTarget> = Vec::new();
        for candidate in candidates {
            let mut target = candidate.target;
            let own_id = target.user_id.to_lowercase();
            let away = away.get(&own_id).filter(|_| candidate.applies_override);
            if let Some(away) = away {
                let Some(cover) = away.cover_user_id.clone() else {
                    if said.insert(own_id.clone()) {
                        let who = name_of(&target.user_id);
                        not_paged.push(NotPaged::AwayWithNobodyCovering(who, away.ends_at));
                    }
                    continue;
                };
                if members.contains(&cover.to_lowercase()) || !members.contains(&own_id) {
                    let who = name_of(&target.user_id);
                    target = LevelTarget {
                        user_id: cover,
                        reached_through: ReachedThrough::CoveringFor(who).if_named(),
                    };
                } else if said.insert(cover.to_lowercase()) {
                    // A cover who left the project: the page goes to the person themselves.
                    not_paged.push(NotPaged::NotProjectMember(name_of(&cover)));
                }
            }
            let key = target.user_id.to_lowercase();
            if !seen.insert(key.clone()) {
                continue;
            }
            if !members.contains(&key) {
                not_paged.push(NotPaged::NotProjectMember(name_of(&target.user_id)));
                continue;
            }
            targets.push(target);
        }
        if teams.is_empty() && users.is_empty() && schedules.is_empty() {
            not_paged.push(NotPaged::LevelNamesNobody(order));
        }
        Ok(Level { targets, not_paged })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schedule_math::{
        DailyRestriction, LayerConfig, RestrictionTimes, RestrictionType, RotationInterval,
        RotationUnit, WallClockTime,
    };

    fn rule(id: &str, order: Option<i64>) -> EscalationRuleRow {
        EscalationRuleRow {
            id: id.to_string(),
            order,
            escalate_after_in_minutes: order.map(|order| order * 10),
        }
    }

    #[test]
    fn the_first_level_is_at_the_lowest_place_and_a_place_shared_goes_by_id() {
        let rules = [
            rule("c", Some(3)),
            rule("B", Some(2)),
            rule("a", Some(2)),
            rule("none", None),
        ];
        let sorted: Vec<&str> = sort_policy_levels(&rules)
            .iter()
            .map(|rule| rule.id.as_str())
            .collect();
        assert_eq!(sorted, vec!["a", "B", "c"]);
    }

    #[test]
    fn later_levels_are_every_rule_after_the_first_by_place_with_how_long_the_one_before_waits() {
        let rules = [
            rule("first", Some(1)),
            rule("none", None),
            rule("third", Some(5)),
            rule("", Some(7)),
            rule("second", Some(2)),
        ];
        let later = |id: &str, order: i64, escalate_after_in_minutes: Option<i64>| LaterRule {
            id: id.to_string(),
            order,
            escalate_after_in_minutes,
        };
        // The one without a place is last; one without an id is left out, and its wait counts.
        assert_eq!(
            later_levels_of(&rules),
            vec![
                later("second", 2, Some(10)),
                later("third", 5, Some(20)),
                later("none", 5, Some(70)),
            ]
        );
    }

    fn now() -> DateTime<Utc> {
        DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap_or_default()
    }

    fn away(
        id: &str,
        cover: Option<&str>,
        policy: Option<&str>,
        starts_in_minutes: i64,
        created_minutes_ago: i64,
    ) -> OverrideRow {
        let now = now();
        OverrideRow {
            id: id.to_string(),
            record: UserOverrideRecord {
                override_user_id: "ana".to_string(),
                route_alerts_to_user_id: cover.map(str::to_string),
                on_call_duty_policy_id: policy.map(str::to_string),
                starts_at: now + Duration::minutes(starts_in_minutes),
                ends_at: now + Duration::hours(5),
            },
            created_at: Some(now - Duration::minutes(created_minutes_ago)),
        }
    }

    #[test]
    fn the_override_that_decides_names_a_cover_is_the_policys_own_and_starts_first() {
        let policy = "p";
        // Another policy's own override never applies here.
        assert_eq!(
            pick_away_override(&[away("x", Some("bob"), Some("other"), 0, 0)], policy),
            None
        );
        // A cover wins over a skip of the same scope; the policy's own over a global one.
        let decided = pick_away_override(
            &[
                away("1", None, Some(policy), -10, 9),
                away("2", Some("bob"), None, -20, 9),
                away("3", Some("carol"), Some(policy), -5, 9),
            ],
            policy,
        );
        assert_eq!(
            decided,
            Some(AwayOverride {
                cover_user_id: Some("carol".to_string()),
                ends_at: now() + Duration::hours(5),
            })
        );
        // Then the one that starts first, then the one added first.
        let decided = pick_away_override(
            &[
                away("1", Some("bob"), None, -5, 9),
                away("2", Some("carol"), None, -10, 1),
                away("3", Some("dan"), None, -10, 8),
            ],
            policy,
        );
        assert_eq!(
            decided,
            Some(AwayOverride {
                cover_user_id: Some("dan".to_string()),
                ends_at: now() + Duration::hours(5),
            })
        );
        // A skip: nobody covers.
        assert_eq!(
            pick_away_override(&[away("1", Some(""), None, -5, 9)], policy),
            Some(AwayOverride {
                cover_user_id: None,
                ends_at: now() + Duration::hours(5),
            })
        );
    }

    fn office_hours_layer(start: DateTime<Utc>) -> LayerInput {
        LayerInput {
            layer_id: "l".to_string(),
            priority: 1,
            users: vec!["ana".to_string()],
            config: LayerConfig {
                start_date_time_of_layer: start,
                hand_off_time: start,
                rotation: RotationInterval::new(RotationUnit::Day, 1),
                restriction_times: RestrictionTimes {
                    restriction_type: RestrictionType::Daily,
                    day_restriction_times: Some(DailyRestriction {
                        start_time: WallClockTime::new(8, 0, 0),
                        end_time: WallClockTime::new(16, 0, 0),
                    }),
                    weekly_restriction_times: Vec::new(),
                },
                timezone: Some("UTC".to_string()),
            },
            holidays: Vec::new(),
        }
    }

    #[test]
    fn a_schedule_is_in_its_off_hours_until_the_active_hours_it_covers_only_begin() {
        let monday = DateTime::parse_from_rfc3339("2026-12-14T00:00:00Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default();
        let layers = [office_hours_layer(monday - Duration::days(7))];
        let evening = monday + Duration::hours(20);
        let noon = monday + Duration::hours(12);
        let next_opening = monday + Duration::hours(32);
        assert_eq!(off_hours_until(true, &layers, evening), Some(next_opening));
        assert_eq!(off_hours_until(true, &layers, noon), None);
        // Around the clock, and with no layers, there are no off hours.
        assert_eq!(off_hours_until(false, &layers, evening), None);
        assert_eq!(off_hours_until(true, &[], evening), None);
        // The first seconds of the hours are off hours still, until they settle.
        let opening = monday + Duration::hours(8);
        assert_eq!(
            off_hours_until(true, &layers, opening + Duration::seconds(2)),
            Some(opening + Duration::seconds(ON_CALL_HOURS_SETTLE_SECONDS))
        );
    }
}
