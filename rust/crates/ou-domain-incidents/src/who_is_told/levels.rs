//! Who a policy's escalation levels reach right now, read as a test of the policy reads them
//! (`OnCallTestPageService.readFirstLevel`, `readEscalationRules` and `readLevel`, and
//! `WhoIsToldService.readLaterLevels`), without paging anybody: each level's people, each
//! team's accepted members and whoever is on call in its schedules - a user override sending a
//! person's page to who covers them, or skipping them while they are away - nobody twice, and
//! the targets that reach nobody, with why.
//!
//! Only what a break reads of a target that reaches nobody is kept: why, as a code. The names
//! the card words it with are not read.

use super::model::NotPagedCode;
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

/// Who one level pages right now (`PolicyLevel`): the people, in the order it pages them, and
/// why each of its targets that reaches nobody does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Level {
    /// The people, by id, each once.
    pub targets: Vec<String>,
    /// Why each target that reaches nobody does.
    pub not_paged: Vec<NotPagedCode>,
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
    /// Who it pages.
    pub level: Level,
}

/// One escalation rule of a policy: its id and its place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EscalationRuleRow {
    /// Its id.
    pub id: String,
    /// Its place, when it has one.
    pub order: Option<i64>,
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
        r#"SELECT "_id"::text AS "id", "order"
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

/// The levels after a policy's first, as `readLaterLevels` takes them: the rules by place, one
/// without a place last, each but the first with the place it is at (or its turn, without one).
pub fn later_levels_of(rules: &[EscalationRuleRow]) -> Vec<(String, i64)> {
    let mut sorted: Vec<&EscalationRuleRow> = rules.iter().collect();
    // A stable sort, as JavaScript's.
    sorted.sort_by_key(|rule| rule.order.unwrap_or(i64::MAX));
    sorted
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, rule)| !rule.id.is_empty())
        .map(|(index, rule)| {
            let turn = i64::try_from(index).unwrap_or(i64::MAX).saturating_add(1);
            (rule.id.clone(), rule.order.unwrap_or(turn))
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
        .map(|rule| rule.id.clone())
        .and_then(|id| uuid(&id));
    let Some(first) = first else {
        return Ok(FirstLevel {
            level: Level {
                targets: Vec::new(),
                not_paged: vec![NotPagedCode::PolicyHasNoLevels],
            },
            level_count,
        });
    };
    Ok(FirstLevel {
        level: reader.read_level(policy, first).await?,
        level_count,
    })
}

/// A user override in force that decides what happens to a person's pages (`AwayOverride`):
/// who covers them, none while they are skipped.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AwayOverride {
    cover_user_id: Option<String>,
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
    })
}

/// Whether a schedule nobody is on call in is in its off hours at `at`
/// (`ScheduleOnCallHours.getOffHoursAt`): it covers only its layers' active hours, and they
/// begin later - within the days paging looks ahead. The first seconds of the hours count as
/// off hours until they settle.
pub fn is_off_hours_at(
    covers_only_active_hours: bool,
    layers: &[LayerInput],
    at: DateTime<Utc>,
) -> bool {
    if !covers_only_active_hours || layers.is_empty() {
        return false;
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
        return millis(*start) > millis(from) && at < settled_at && settled_at < *end;
    }
    // The next start after `at` (`getNextStart`): none inside, so any start ahead.
    windows.iter().any(|(start, _)| millis(*start) > millis(at))
}

/// A schedule's layers as a level reads them (`getScheduleLayerProps`): the people in them who
/// still have an account, and whether it covers only its layers' active hours.
#[derive(Debug, Clone)]
struct ScheduleLayers {
    project_id: String,
    layers: Vec<LayerInput>,
    covers_only_active_hours: bool,
}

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

    /// Who one level of a policy pages right now (`readLevel`): its people, each team's
    /// accepted members and whoever is on call in its schedules - a user override sending a
    /// person's page to who covers them, or skipping them while they are away - and nobody
    /// twice; with why each target that reaches nobody does.
    pub async fn read_level(&mut self, policy: Uuid, rule: Uuid) -> Result<Level, DomainError> {
        struct Candidate {
            user_id: String,
            applies_override: bool,
        }
        let mut not_paged: Vec<NotPagedCode> = Vec::new();
        let mut candidates: Vec<Candidate> = Vec::new();

        let teams: Vec<Option<Uuid>> = sqlx::query_scalar(
            r#"SELECT "teamId" FROM "OnCallDutyPolicyEscalationRuleTeam"
               WHERE "onCallDutyPolicyEscalationRuleId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC LIMIT $2"#,
        )
        .bind(rule)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(self.pool)
        .await
        .map_err(failed("the teams of an escalation rule"))?;
        for team in teams.iter().flatten() {
            let members = self.team_members(*team).await?;
            if members.is_empty() {
                not_paged.push(NotPagedCode::TeamHasNoMembers);
            }
            candidates.extend(members.into_iter().map(|user_id| Candidate {
                user_id,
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
            user_id: user_id.clone(),
            applies_override: true,
        }));

        let schedules: Vec<(Option<String>, Option<bool>)> = sqlx::query_as(
            r#"SELECT "onCallDutyPolicyScheduleId"::text, "pageNextInRotation"
               FROM "OnCallDutyPolicyEscalationRuleSchedule"
               WHERE "onCallDutyPolicyEscalationRuleId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC LIMIT $2"#,
        )
        .bind(rule)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(self.pool)
        .await
        .map_err(failed("the schedules of an escalation rule"))?;
        let policy_text = policy.to_string();
        for (schedule_id, next_in_rotation) in &schedules {
            let Some(schedule_id) = schedule_id.as_deref().filter(|id| !id.is_empty()) else {
                continue;
            };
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
                    Some(user_id) => candidates.push(Candidate {
                        user_id,
                        applies_override: false,
                    }),
                    None => not_paged.push(NotPagedCode::NobodyNextInRotation),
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
                // The schedule applied its overrides already.
                Some(user_id) => candidates.push(Candidate {
                    user_id,
                    applies_override: false,
                }),
                None => {
                    // Nobody is meant to be on call in its off hours (#12654).
                    let is_off_hours = read.as_ref().is_some_and(|read| {
                        is_off_hours_at(read.covers_only_active_hours, &read.layers, self.now)
                    });
                    not_paged.push(if is_off_hours {
                        NotPagedCode::OffHours
                    } else {
                        NotPagedCode::NobodyOnCall
                    });
                }
            }
        }

        let overridden: Vec<Uuid> = candidates
            .iter()
            .filter(|candidate| candidate.applies_override)
            .filter_map(|candidate| uuid(&candidate.user_id))
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let away = self.away_overrides(&overridden, policy).await?;
        let mut paged: Vec<String> = Vec::new();
        for candidate in &candidates {
            let mut user_id = candidate.user_id.clone();
            if candidate.applies_override {
                match away.get(&candidate.user_id.to_lowercase()) {
                    Some(AwayOverride {
                        cover_user_id: None,
                    }) => {
                        not_paged.push(NotPagedCode::AwayWithNobodyCovering);
                        continue;
                    }
                    Some(AwayOverride {
                        cover_user_id: Some(cover),
                    }) => user_id = cover.clone(),
                    None => {}
                }
            }
            paged.push(user_id);
        }
        let members = self.project_members(&paged).await?;
        let mut seen: HashSet<String> = HashSet::new();
        let mut targets: Vec<String> = Vec::new();
        for user_id in paged {
            let key = user_id.to_lowercase();
            if !seen.insert(key.clone()) {
                continue;
            }
            if !members.contains(&key) {
                not_paged.push(NotPagedCode::NotProjectMember);
                continue;
            }
            targets.push(user_id);
        }
        if teams.is_empty() && users.is_empty() && schedules.is_empty() {
            not_paged.push(NotPagedCode::LevelNamesNobody);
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
    fn later_levels_are_every_rule_after_the_first_by_place_one_without_a_place_last() {
        let rules = [
            rule("first", Some(1)),
            rule("none", None),
            rule("third", Some(5)),
            rule("", Some(7)),
            rule("second", Some(2)),
        ];
        assert_eq!(
            later_levels_of(&rules),
            vec![
                ("second".to_string(), 2),
                ("third".to_string(), 5),
                ("none".to_string(), 5),
            ]
        );
    }

    fn away(
        id: &str,
        cover: Option<&str>,
        policy: Option<&str>,
        starts_in_minutes: i64,
        created_minutes_ago: i64,
    ) -> OverrideRow {
        let now = DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap_or_default();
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
                cover_user_id: Some("carol".to_string())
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
                cover_user_id: Some("dan".to_string())
            })
        );
        // A skip: nobody covers.
        assert_eq!(
            pick_away_override(&[away("1", Some(""), None, -5, 9)], policy),
            Some(AwayOverride {
                cover_user_id: None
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
    fn a_schedule_is_in_its_off_hours_only_when_it_covers_its_active_hours_and_they_begin_later() {
        let monday = DateTime::parse_from_rfc3339("2026-12-14T00:00:00Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default();
        let layers = [office_hours_layer(monday - Duration::days(7))];
        let evening = monday + Duration::hours(20);
        let noon = monday + Duration::hours(12);
        assert!(is_off_hours_at(true, &layers, evening));
        assert!(!is_off_hours_at(true, &layers, noon));
        // Around the clock, and with no layers, there are no off hours.
        assert!(!is_off_hours_at(false, &layers, evening));
        assert!(!is_off_hours_at(true, &[], evening));
        // The first seconds of the hours, before they settle, are off hours still.
        let opening = monday + Duration::hours(8) + Duration::seconds(2);
        assert!(is_off_hours_at(true, &layers, opening));
    }
}
