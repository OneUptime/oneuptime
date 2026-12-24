//! Whom an escalation rule pages now, and through which of its rows (Node's
//! `EscalationRuleReach`): somebody by name, everybody in a team, whoever is on call in a
//! schedule or is next in its rotation. Only members of the project count: nothing pages
//! somebody who is only invited, or who has left.

use crate::escalation::schedule_layer_inputs;
use crate::policy_runs::schedule_handoff::{db_err, read_members};
use crate::schedule_math::{ScheduleResolution, UserOverrideRecord};
use crate::state::{DomainError, OnCallStore};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::collections::BTreeMap;
use uuid::Uuid;

/// What a row of an escalation rule pages: somebody, a team, or whoever is on call in a schedule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum RuleTargetKind {
    User,
    Team,
    Schedule,
}

impl RuleTargetKind {
    /// The table of its rows.
    pub(crate) const fn table(self) -> &'static str {
        match self {
            Self::User => "OnCallDutyPolicyEscalationRuleUser",
            Self::Team => "OnCallDutyPolicyEscalationRuleTeam",
            Self::Schedule => "OnCallDutyPolicyEscalationRuleSchedule",
        }
    }

    /// The column a row names what it pages by, and the relation that holds it.
    pub(crate) const fn columns(self) -> (&'static str, &'static str) {
        match self {
            Self::User => ("userId", "user"),
            Self::Team => ("teamId", "team"),
            Self::Schedule => ("onCallDutyPolicyScheduleId", "onCallDutyPolicySchedule"),
        }
    }
}

/// How a row of a rule pages somebody.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathKind {
    /// It names them.
    Person,
    /// They are in the team it names.
    Team,
    /// They are on call in the schedule it names.
    OnCall,
    /// They are next in the rotation of the schedule it names.
    NextInRotation,
}

impl PathKind {
    /// Whether it pages them for as long as the row is there, whoever is on call.
    pub(crate) const fn lasts(self) -> bool {
        matches!(self, Self::Person | Self::Team)
    }
}

/// A row of a rule that pages somebody.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Path {
    kind: PathKind,
    row: Uuid,
    added_at: DateTime<Utc>,
}

/// An escalation rule, with its policy and project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RuleIds {
    pub(crate) project: Uuid,
    pub(crate) policy: Uuid,
    pub(crate) rule: Uuid,
}

/// Whom a rule pages, each with every row of it that does.
#[derive(Debug)]
pub(crate) struct RuleReach(BTreeMap<Uuid, Vec<Path>>);

impl RuleReach {
    /// Reads it as of `now`. Without `with_schedules`, only whom it pages by name and by team. With
    /// `was_there_at`, through the rows that were taken out of it since then too.
    pub(crate) async fn read(
        pool: &PgPool,
        store: &dyn OnCallStore,
        rule: RuleIds,
        with_schedules: bool,
        was_there_at: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Result<Self, DomainError> {
        let mut found: Vec<(Uuid, Path)> = Vec::new();
        let by_name: Vec<(Uuid, DateTime<Utc>, Uuid)> = sqlx::query_as(
            r#"SELECT "_id", "createdAt", "userId" FROM "OnCallDutyPolicyEscalationRuleUser"
               WHERE "projectId" = $1 AND "onCallDutyPolicyEscalationRuleId" = $2
                 AND "userId" IS NOT NULL AND ("deletedAt" IS NULL OR "deletedAt" > $3)"#,
        )
        .bind(rule.project)
        .bind(rule.rule)
        .bind(was_there_at)
        .fetch_all(pool)
        .await
        .map_err(db_err)?;
        let by_team: Vec<(Uuid, DateTime<Utc>, Uuid)> = sqlx::query_as(
            r#"SELECT paged."_id", paged."createdAt", member."userId"
               FROM "OnCallDutyPolicyEscalationRuleTeam" paged
               JOIN "TeamMember" member
                 ON member."teamId" = paged."teamId" AND member."projectId" = $1
                AND member."hasAcceptedInvitation" = TRUE AND member."deletedAt" IS NULL
               WHERE paged."projectId" = $1 AND paged."onCallDutyPolicyEscalationRuleId" = $2
                 AND (paged."deletedAt" IS NULL OR paged."deletedAt" > $3)"#,
        )
        .bind(rule.project)
        .bind(rule.rule)
        .bind(was_there_at)
        .fetch_all(pool)
        .await
        .map_err(db_err)?;
        for (kind, rows) in [(PathKind::Person, by_name), (PathKind::Team, by_team)] {
            found.extend(rows.into_iter().map(|(row, added_at, person)| {
                (
                    person,
                    Path {
                        kind,
                        row,
                        added_at,
                    },
                )
            }));
        }
        if with_schedules {
            let on_call = read_paged_through_schedules(pool, store, rule, was_there_at, now);
            found.extend(on_call.await?);
        }
        let people: Vec<Uuid> = found.iter().map(|(person, _)| *person).collect();
        let members = read_members(pool, rule.project, &people)
            .await
            .map_err(db_err)?;
        let mut reach: BTreeMap<Uuid, Vec<Path>> = BTreeMap::new();
        for (person, path) in found {
            if members.contains(&person) {
                reach.entry(person).or_default().push(path);
            }
        }
        Ok(Self(reach))
    }

    /// Whether the rule pages `person` at all.
    pub(crate) fn pages(&self, person: Uuid) -> bool {
        self.0.contains_key(&person)
    }

    /// Whom `row` of the rule pages.
    pub(crate) fn people_of(&self, row: Uuid) -> Vec<Uuid> {
        let paged = self
            .0
            .iter()
            .filter(|(_, paths)| paths.iter().any(|path| path.row == row));
        paged.map(|(person, _)| *person).collect()
    }

    /// Whether the rule paged `person`, whom `row` pages, before `row` was added: through another
    /// row, of a kind that `counts`.
    pub(crate) fn paged_before(
        &self,
        person: Uuid,
        row: Uuid,
        counts: impl Fn(PathKind) -> bool,
    ) -> bool {
        let Some(paths) = self.0.get(&person) else {
            return false;
        };
        let Some(this) = paths.iter().find(|path| path.row == row) else {
            return false;
        };
        paths.iter().any(|path| {
            path.row != row
                && counts(path.kind)
                && (path.added_at, path.row) < (this.added_at, this.row)
        })
    }
}

/// Whom the schedules of `rule` page at `now`, those taken out of it after `was_there_at` too.
async fn read_paged_through_schedules(
    pool: &PgPool,
    store: &dyn OnCallStore,
    rule: RuleIds,
    was_there_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Result<Vec<(Uuid, Path)>, DomainError> {
    let rows: Vec<(Uuid, DateTime<Utc>, Uuid, bool)> = sqlx::query_as(
        r#"SELECT "_id", "createdAt", "onCallDutyPolicyScheduleId",
                  COALESCE("pageNextInRotation", FALSE)
           FROM "OnCallDutyPolicyEscalationRuleSchedule"
           WHERE "projectId" = $1 AND "onCallDutyPolicyEscalationRuleId" = $2
             AND "onCallDutyPolicyScheduleId" IS NOT NULL
             AND ("deletedAt" IS NULL OR "deletedAt" > $3)"#,
    )
    .bind(rule.project)
    .bind(rule.rule)
    .bind(was_there_at)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let overrides = read_overrides(store, rule.project).await?;
    let mut found = Vec::new();
    for (row, added_at, schedule, next_in_rotation) in rows {
        let paged = paged_through_schedule(
            store,
            &overrides,
            rule.policy,
            schedule,
            next_in_rotation,
            now,
        );
        if let Some(person) = paged.await? {
            let kind = if next_in_rotation {
                PathKind::NextInRotation
            } else {
                PathKind::OnCall
            };
            let path = Path {
                kind,
                row,
                added_at,
            };
            found.push((person, path));
        }
    }
    Ok(found)
}

/// Who covers for whom in the project.
pub(crate) async fn read_overrides(
    store: &dyn OnCallStore,
    project: Uuid,
) -> Result<Vec<UserOverrideRecord>, DomainError> {
    let overrides = store.list_overrides(&project.to_string()).await?;
    Ok(overrides.into_iter().map(|o| o.record).collect())
}

/// Whom `policy` pages through `schedule` at `now`: whoever is on call in it, or the
/// `next_in_rotation`.
pub(crate) async fn paged_through_schedule(
    store: &dyn OnCallStore,
    overrides: &[UserOverrideRecord],
    policy: Uuid,
    schedule: Uuid,
    next_in_rotation: bool,
    now: DateTime<Utc>,
) -> Result<Option<Uuid>, DomainError> {
    let Some(schedule) = store.get_schedule(&schedule.to_string()).await? else {
        return Ok(None);
    };
    let layers = schedule_layer_inputs(store, &schedule).await?;
    let policy = policy.to_string();
    let paged = if next_in_rotation {
        ScheduleResolution::next_in_rotation_user(&layers, overrides, Some(&policy), now)
    } else {
        ScheduleResolution::current_on_call_user(&layers, overrides, Some(&policy), now)
    };
    Ok(paged.and_then(|person| Uuid::parse_str(person.trim()).ok()))
}

#[cfg(test)]
mod tests {
    use super::{Path, PathKind, RuleReach};
    use chrono::{Duration, Utc};
    use std::collections::BTreeMap;
    use uuid::Uuid;

    const ADA: Uuid = Uuid::from_u128(1);
    const BOB: Uuid = Uuid::from_u128(2);
    const NAMED: Uuid = Uuid::from_u128(11);
    const IN_TEAM: Uuid = Uuid::from_u128(12);
    const ON_CALL: Uuid = Uuid::from_u128(13);

    #[test]
    fn a_row_pages_somebody_anew_unless_an_older_one_did() {
        let now = Utc::now();
        let path = |kind, row, minutes| Path {
            kind,
            row,
            added_at: now + Duration::minutes(minutes),
        };
        let reach = RuleReach(BTreeMap::from([
            (
                ADA,
                vec![
                    path(PathKind::Team, IN_TEAM, 2),
                    path(PathKind::OnCall, ON_CALL, 1),
                ],
            ),
            (
                BOB,
                vec![
                    path(PathKind::Team, IN_TEAM, 2),
                    path(PathKind::Person, NAMED, 2),
                ],
            ),
        ]));
        assert_eq!(reach.people_of(IN_TEAM), [ADA, BOB]);
        assert_eq!(reach.people_of(NAMED), [BOB]);
        assert!(reach.pages(ADA));
        assert!(!reach.pages(Uuid::from_u128(3)));

        // On call does not last: it pages them anew by their team, unless anything counts.
        assert!(!reach.paged_before(ADA, IN_TEAM, PathKind::lasts));
        assert!(reach.paged_before(ADA, IN_TEAM, |_| true));
        assert!(!reach.paged_before(ADA, ON_CALL, |_| true));
        // Two rows of the same moment: one of them came first, whichever is asked about.
        assert!(!reach.paged_before(BOB, NAMED, PathKind::lasts));
        assert!(reach.paged_before(BOB, IN_TEAM, PathKind::lasts));
        // A row that does not page them.
        assert!(!reach.paged_before(ADA, NAMED, |_| true));
    }
}
