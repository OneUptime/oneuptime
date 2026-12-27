//! Who is on call in a schedule and who is next, as its hand-offs keep them. The schedule's own
//! columns say it for the schedule, and for every policy that has the same people on call through
//! it. A policy with overrides of its own, on a schedule that others page too, has a roster of its
//! own for as long as it is another one (`ou_policy_rosters`): the people and the channels of each
//! policy hear what changes for that policy.
//!
//! A schedule that one policy pages follows that policy's overrides itself: the two are the same.

use chrono::{DateTime, Utc};
use ou_db_pg::announce_update;
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use uuid::Uuid;

/// Who is on call and who is next, and when, as it is kept.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct StoredRoster {
    /// Who is on call now.
    pub(crate) current_user_id: Option<Uuid>,
    /// When they hand off.
    pub(crate) handoff_at: Option<DateTime<Utc>>,
    /// Who is next.
    pub(crate) next_user_id: Option<Uuid>,
    /// When the next shift hands off.
    pub(crate) next_handoff_at: Option<DateTime<Utc>>,
    /// When the shift on call started.
    pub(crate) start_at: Option<DateTime<Utc>>,
    /// When the next shift starts.
    pub(crate) next_start_at: Option<DateTime<Utc>>,
    /// The turn the roster is in.
    pub(crate) turn_key: Option<String>,
    /// Nobody on call in the schedule's off hours, until then.
    pub(crate) off_hours_until: Option<DateTime<Utc>>,
}

/// Whether two moments of a roster are the same (none and none are), to the millisecond.
fn is_same_moment(a: Option<DateTime<Utc>>, b: Option<DateTime<Utc>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.timestamp_millis() == b.timestamp_millis(),
        (None, None) => true,
        _ => false,
    }
}

impl StoredRoster {
    /// Whether `other` is the same roster - the same people, the same times, the same turn: then
    /// nobody is told, and nothing is written.
    fn is_same(&self, other: &StoredRoster) -> bool {
        self.columns_unlike(other).is_empty()
    }

    /// The columns of `OnCallDutyPolicySchedule` in which `other` is another roster.
    fn columns_unlike(&self, other: &StoredRoster) -> Vec<&'static str> {
        [
            (
                "currentUserIdOnRoster",
                self.current_user_id == other.current_user_id,
            ),
            (
                "rosterHandoffAt",
                is_same_moment(self.handoff_at, other.handoff_at),
            ),
            (
                "nextUserIdOnRoster",
                self.next_user_id == other.next_user_id,
            ),
            (
                "rosterNextHandoffAt",
                is_same_moment(self.next_handoff_at, other.next_handoff_at),
            ),
            (
                "rosterStartAt",
                is_same_moment(self.start_at, other.start_at),
            ),
            (
                "rosterNextStartAt",
                is_same_moment(self.next_start_at, other.next_start_at),
            ),
            (
                "rosterTurnKey",
                self.turn_key.as_deref().filter(|key| !key.is_empty())
                    == other.turn_key.as_deref().filter(|key| !key.is_empty()),
            ),
            (
                "rosterOffHoursUntil",
                is_same_moment(self.off_hours_until, other.off_hours_until),
            ),
        ]
        .into_iter()
        .filter(|(_, is_same)| !is_same)
        .map(|(column, _)| column)
        .collect()
    }
}

/// The rosters of one schedule: its own, and those of the policies that have another one.
#[derive(Debug, Clone, Default)]
pub(crate) struct Rosters {
    of_schedule: StoredRoster,
    of_policies: BTreeMap<Uuid, StoredRoster>,
}

impl Rosters {
    /// The schedule's roster, with those of `of_policies` that are not the same.
    pub(super) fn new(
        of_schedule: StoredRoster,
        of_policies: impl IntoIterator<Item = (Uuid, StoredRoster)>,
    ) -> Self {
        let of_policies = of_policies
            .into_iter()
            .filter(|(_, roster)| !roster.is_same(&of_schedule))
            .collect();
        Self {
            of_schedule,
            of_policies,
        }
    }

    /// As they are kept for `schedule_id`; none when the schedule is gone.
    pub(crate) async fn read(
        pool: &PgPool,
        schedule_id: Uuid,
    ) -> Result<Option<Self>, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT NULL::uuid AS "policy_id", "currentUserIdOnRoster" AS "current_user_id",
                      "rosterHandoffAt" AS "handoff_at", "nextUserIdOnRoster" AS "next_user_id",
                      "rosterNextHandoffAt" AS "next_handoff_at", "rosterStartAt" AS "start_at",
                      "rosterNextStartAt" AS "next_start_at", "rosterTurnKey"::text AS "turn_key",
                      "rosterOffHoursUntil" AS "off_hours_until"
               FROM "OnCallDutyPolicySchedule"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               UNION ALL
               SELECT "policy_id", "current_user_id", "handoff_at", "next_user_id",
                      "next_handoff_at", "start_at", "next_start_at", "turn_key", "off_hours_until"
               FROM "ou_policy_rosters"
               WHERE "schedule_id" = $1"#,
        )
        .bind(schedule_id)
        .fetch_all(pool)
        .await?;
        let mut of_schedule = None;
        let mut of_policies = BTreeMap::new();
        for row in &rows {
            let roster = StoredRoster {
                current_user_id: row.try_get("current_user_id")?,
                handoff_at: row.try_get("handoff_at")?,
                next_user_id: row.try_get("next_user_id")?,
                next_handoff_at: row.try_get("next_handoff_at")?,
                start_at: row.try_get("start_at")?,
                next_start_at: row.try_get("next_start_at")?,
                turn_key: row.try_get("turn_key")?,
                off_hours_until: row.try_get("off_hours_until")?,
            };
            match row.try_get::<Option<Uuid>, _>("policy_id")? {
                Some(policy) => {
                    of_policies.insert(policy, roster);
                }
                None => of_schedule = Some(roster),
            }
        }
        Ok(of_schedule.map(|of_schedule| Self {
            of_schedule,
            of_policies,
        }))
    }

    /// The schedule's.
    pub(super) fn of_schedule(&self) -> &StoredRoster {
        &self.of_schedule
    }

    /// That of `policy`, which pages whoever is on call in the schedule.
    pub(crate) fn of(&self, policy: Uuid) -> &StoredRoster {
        self.of_policies.get(&policy).unwrap_or(&self.of_schedule)
    }

    /// Whether `other` are the same: then nobody is told, and nothing is written.
    pub(super) fn is_same(&self, other: &Self) -> bool {
        self.of_schedule.is_same(&other.of_schedule)
            && self.of_policies.keys().eq(other.of_policies.keys())
            && self
                .of_policies
                .iter()
                .all(|(policy, roster)| roster.is_same(other.of(*policy)))
    }

    /// Has the schedule due for a hand-off at `now`: the next run looks at it again.
    pub(super) fn leave_due(&mut self, now: DateTime<Utc>) {
        self.of_schedule.handoff_at = Some(now);
    }

    /// Keeps them for `schedule_id` in place of `previous`: none of the schedule's hooks run, and
    /// the workflows that wait for its updates start when its own roster changed. A layer change
    /// waiting on `rosterRefreshDueAt` is left waiting: `TellLayerChanges` tells it.
    pub(super) async fn store(
        &self,
        pool: &PgPool,
        schedule_id: Uuid,
        previous: &Self,
    ) -> Result<(), sqlx::Error> {
        let mut transaction = pool.begin().await?;
        let policies: Vec<Uuid> = self.of_policies.keys().copied().collect();
        sqlx::query(
            r#"DELETE FROM "ou_policy_rosters"
               WHERE "schedule_id" = $1 AND "policy_id" <> ALL($2::uuid[])"#,
        )
        .bind(schedule_id)
        .bind(policies)
        .execute(&mut *transaction)
        .await?;
        for (policy, roster) in &self.of_policies {
            // A policy deleted meanwhile has none.
            sqlx::query(
                r#"INSERT INTO "ou_policy_rosters"
                       ("schedule_id", "policy_id", "current_user_id", "handoff_at", "next_user_id",
                        "next_handoff_at", "start_at", "next_start_at", "turn_key",
                        "off_hours_until")
                   SELECT $1, "_id", $3, $4, $5, $6, $7, $8, $9, $10
                   FROM "OnCallDutyPolicy" WHERE "_id" = $2
                   ON CONFLICT ("schedule_id", "policy_id") DO UPDATE
                   SET "current_user_id" = EXCLUDED."current_user_id",
                       "handoff_at" = EXCLUDED."handoff_at",
                       "next_user_id" = EXCLUDED."next_user_id",
                       "next_handoff_at" = EXCLUDED."next_handoff_at",
                       "start_at" = EXCLUDED."start_at",
                       "next_start_at" = EXCLUDED."next_start_at",
                       "turn_key" = EXCLUDED."turn_key",
                       "off_hours_until" = EXCLUDED."off_hours_until""#,
            )
            .bind(schedule_id)
            .bind(policy)
            .bind(roster.current_user_id)
            .bind(roster.handoff_at)
            .bind(roster.next_user_id)
            .bind(roster.next_handoff_at)
            .bind(roster.start_at)
            .bind(roster.next_start_at)
            .bind(roster.turn_key.as_deref())
            .bind(roster.off_hours_until)
            .execute(&mut *transaction)
            .await?;
        }
        let changed = previous.of_schedule.columns_unlike(&self.of_schedule);
        if changed.is_empty() {
            return transaction.commit().await;
        }
        let roster = &self.of_schedule;
        sqlx::query(
            r#"UPDATE "OnCallDutyPolicySchedule"
               SET "currentUserIdOnRoster" = $2,
                   "rosterHandoffAt" = $3,
                   "nextUserIdOnRoster" = $4,
                   "rosterNextHandoffAt" = $5,
                   "rosterStartAt" = $6,
                   "rosterNextStartAt" = $7,
                   "rosterTurnKey" = LEFT($8, 500),
                   "rosterOffHoursUntil" = $9,
                   "version" = "version" + 1,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(schedule_id)
        .bind(roster.current_user_id)
        .bind(roster.handoff_at)
        .bind(roster.next_user_id)
        .bind(roster.next_handoff_at)
        .bind(roster.start_at)
        .bind(roster.next_start_at)
        .bind(roster.turn_key.as_deref())
        .bind(roster.off_hours_until)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        announce_update("OnCallDutyPolicySchedule", &[schedule_id], &changed).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeZone};

    const PAYMENTS: Uuid = Uuid::from_u128(1);
    const SEARCH: Uuid = Uuid::from_u128(2);
    const ANA: Uuid = Uuid::from_u128(11);
    const BEN: Uuid = Uuid::from_u128(12);

    /// `person` is on call until nine.
    fn on_call(person: Uuid) -> StoredRoster {
        StoredRoster {
            current_user_id: Some(person),
            handoff_at: Utc.with_ymd_and_hms(2026, 12, 17, 9, 0, 0).single(),
            ..StoredRoster::default()
        }
    }

    #[test]
    fn a_roster_is_the_same_to_the_millisecond_and_with_no_turn_as_an_empty_one() {
        let roster = StoredRoster {
            turn_key: Some(String::new()),
            ..on_call(ANA)
        };
        let later_by = |by: Duration| StoredRoster {
            handoff_at: roster.handoff_at.map(|at| at + by),
            turn_key: None,
            ..roster.clone()
        };
        assert!(roster.is_same(&later_by(Duration::microseconds(300))));
        assert!(!roster.is_same(&later_by(Duration::seconds(1))));
        assert!(!roster.is_same(&on_call(BEN)));
    }

    #[test]
    fn only_a_policy_with_another_roster_than_the_schedules_has_its_own() {
        let same = [(PAYMENTS, on_call(ANA)), (SEARCH, on_call(ANA))];
        let same = Rosters::new(on_call(ANA), same);
        assert!(same.of_policies.is_empty());

        let of_policies = [(PAYMENTS, on_call(BEN)), (SEARCH, on_call(ANA))];
        let covered = Rosters::new(on_call(ANA), of_policies);
        assert_eq!(covered.of(PAYMENTS).current_user_id, Some(BEN));
        assert_eq!(covered.of(SEARCH).current_user_id, Some(ANA));
        assert_eq!(covered.of_schedule().current_user_id, Some(ANA));
        assert!(!covered.is_same(&same) && !same.is_same(&covered));
        assert!(covered.is_same(&covered.clone()));

        // The same people, on the other policy.
        let of_policies = [(PAYMENTS, on_call(ANA)), (SEARCH, on_call(BEN))];
        assert!(!covered.is_same(&Rosters::new(on_call(ANA), of_policies)));
    }
}
