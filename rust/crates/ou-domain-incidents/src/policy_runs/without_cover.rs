//! Whoever stays on call in a schedule because the person named to cover for them is no member of
//! the project (#22214): only invited to it, or gone from it. Nothing pages such a cover, so the
//! turn stays with the person who is away, and they are told that it does, and why, as the cover
//! would have begun.
//!
//! Nobody else comes on call then, so the rosters do not say whether it was told. It is noted as
//! who has a notice is ([`ou_db_pg::owed_notices`]): in each schedule once for an override, the
//! cover it names and its start.

use super::policy_rosters::StoredRoster;
use crate::schedule_math::{is_own_turn, OverrideContext, UserOverrideRecord, UserOverrideUtil};
use crate::state::StoredUserOverride;
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use std::collections::HashSet;
use uuid::Uuid;

/// Somebody on call who is away, and whose cover nothing pages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WithoutCover {
    /// Who was to cover for them.
    pub(super) cover: Uuid,
    /// Until when.
    pub(super) until: DateTime<Utc>,
    /// Whether nobody was told of it yet.
    pub(super) is_news: bool,
    /// What is to be noted once somebody was: one note for each override in force that names such
    /// a cover for them.
    pub(super) untold: Vec<String>,
}

/// The note of `entry`; the same as [`UNTOLD`] reads. One that names another cover, or begins at
/// another time, is news again.
fn note(entry: &StoredUserOverride, cover: Uuid) -> Option<String> {
    let id = Uuid::parse_str(&entry.id).ok()?;
    let starts_at = entry.record.starts_at.timestamp();
    Some(format!("without-cover:{id}:{cover}:{starts_at}"))
}

fn cover_of(ov: &UserOverrideRecord) -> Option<Uuid> {
    let cover = ov.route_alerts_to_user_id.as_deref()?;
    Uuid::parse_str(cover).ok()
}

impl WithoutCover {
    /// What it is to whoever `roster` has on call at `now` in the schedule and policy of `context`:
    /// nothing unless the turn is their own, and the override that decides for them names a cover
    /// who is no member.
    pub(super) fn of(
        overrides: &[StoredUserOverride],
        context: OverrideContext<'_>,
        roster: &StoredRoster,
        now: DateTime<Utc>,
    ) -> Option<Self> {
        let person = roster.current_user_id?.to_string();
        if !roster.turn_key.as_deref().is_some_and(is_own_turn) {
            return None;
        }
        let in_force: Vec<&StoredUserOverride> = overrides
            .iter()
            .filter(|entry| UserOverrideUtil::is_in_force(&entry.record, context, &person, now))
            .collect();
        let records: Vec<UserOverrideRecord> =
            in_force.iter().map(|entry| entry.record.clone()).collect();
        let decides = UserOverrideUtil::in_force(&records, context, &person, now)
            .filter(|ov| ov.cover_is_no_member)?;
        let untold = in_force
            .into_iter()
            .filter(|entry| entry.record.cover_is_no_member)
            .filter_map(|entry| note(entry, cover_of(&entry.record)?));
        Some(Self {
            cover: cover_of(decides)?,
            until: decides.ends_at,
            is_news: true,
            untold: untold.collect(),
        })
    }
}

/// Reads what was told of `all` in the schedule `schedule_id` before.
pub(super) async fn read_told(
    pool: &PgPool,
    schedule_id: Uuid,
    all: Vec<&mut WithoutCover>,
) -> Result<(), sqlx::Error> {
    if all.is_empty() {
        return Ok(());
    }
    let notes: Vec<&String> = all.iter().flat_map(|one| &one.untold).collect();
    let told: Vec<String> = sqlx::query_scalar(
        r#"SELECT "notice" FROM "ou_notice_readers"
           WHERE "notice" = ANY($1::text[]) AND "reader" = $2::text"#,
    )
    .bind(notes)
    .bind(schedule_id.to_string())
    .fetch_all(pool)
    .await?;
    let told: HashSet<String> = told.into_iter().collect();
    for one in all {
        one.is_news = !one.untold.iter().any(|note| told.contains(note));
        one.untold.retain(|note| !told.contains(note));
    }
    Ok(())
}

/// Notes `untold` as told in the schedule `schedule_id`.
pub(super) async fn note_told(
    pool: &PgPool,
    schedule_id: Uuid,
    untold: &[&String],
) -> Result<(), sqlx::Error> {
    if untold.is_empty() {
        return Ok(());
    }
    sqlx::query(
        r#"INSERT INTO "ou_notice_readers" ("notice", "reader")
           SELECT note, $2::text FROM unnest($1::text[]) AS note
           ON CONFLICT DO NOTHING"#,
    )
    .bind(untold)
    .bind(schedule_id.to_string())
    .execute(pool)
    .await
    .map(drop)
}

/// Schedules with somebody on call, on a turn of their own, for whom an override that began by `$1`
/// names a cover who is no member, which was not told yet: those of [`WithoutCover::of`]. A
/// schedule that no policy in service pages has nobody to tell.
pub(super) const UNTOLD: &str = r#"SELECT DISTINCT schedule."_id"
   FROM "OnCallDutyPolicyUserOverride" away
   JOIN "OnCallDutyPolicySchedule" schedule
     ON schedule."projectId" = away."projectId" AND schedule."deletedAt" IS NULL
    AND (away."onCallDutyPolicyScheduleId" IS NULL
         OR away."onCallDutyPolicyScheduleId" = schedule."_id")
   JOIN "OnCallDutyPolicyEscalationRuleSchedule" paged
     ON paged."onCallDutyPolicyScheduleId" = schedule."_id" AND paged."deletedAt" IS NULL
    AND NOT COALESCE(paged."pageNextInRotation", FALSE)
    AND (away."onCallDutyPolicyId" IS NULL
         OR away."onCallDutyPolicyId" = paged."onCallDutyPolicyId")
   JOIN "OnCallDutyPolicyEscalationRule" rule
     ON rule."_id" = paged."onCallDutyPolicyEscalationRuleId" AND rule."deletedAt" IS NULL
   JOIN "OnCallDutyPolicy" policy
     ON policy."_id" = paged."onCallDutyPolicyId" AND policy."deletedAt" IS NULL
    AND NOT policy."isArchived"
   LEFT JOIN "ou_policy_rosters" own
     ON own."schedule_id" = schedule."_id" AND own."policy_id" = policy."_id"
   CROSS JOIN LATERAL (
       SELECT CASE WHEN own."policy_id" IS NULL THEN schedule."currentUserIdOnRoster"
                   ELSE own."current_user_id" END AS "person",
              CASE WHEN own."policy_id" IS NULL THEN schedule."rosterTurnKey"::text
                   ELSE own."turn_key" END AS "turn_key"
   ) on_call
   WHERE away."deletedAt" IS NULL AND away."startsAt" <= $1 AND away."endsAt" > $1
     AND away."overrideUserId" = on_call."person"
     AND split_part(on_call."turn_key", '|', 2) = ''
     AND away."routeAlertsToUserId" IS NOT NULL
     AND NOT EXISTS (
         SELECT 1 FROM "TeamMember" member
         WHERE member."projectId" = away."projectId"
           AND member."userId" = away."routeAlertsToUserId"
           AND member."hasAcceptedInvitation" = TRUE AND member."deletedAt" IS NULL)
     AND NOT EXISTS (
         SELECT 1 FROM "ou_notice_readers" told
         WHERE told."reader" = schedule."_id"::text
           AND told."notice" = 'without-cover:' || away."_id"::text || ':'
               || away."routeAlertsToUserId"::text || ':'
               || floor(EXTRACT(EPOCH FROM away."startsAt"))::bigint::text)
     AND ($2::uuid IS NULL OR schedule."_id" > $2)
   ORDER BY schedule."_id" ASC LIMIT $3"#;

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    const ANA: Uuid = Uuid::from_u128(1);
    const CAROL: Uuid = Uuid::from_u128(2);
    const IVY: Uuid = Uuid::from_u128(3);
    const DAN: Uuid = Uuid::from_u128(4);
    const PAYMENTS: &str = "payments";
    const ROTA: &str = "rota";

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000, 0).unwrap_or_default()
    }

    /// The override `id` of Ana, for every policy, from an hour ago for three hours: `cover` covers
    /// for them, who is a member of the project or not.
    fn away(id: u128, cover: Option<Uuid>, is_member: bool) -> StoredUserOverride {
        StoredUserOverride {
            id: Uuid::from_u128(id).to_string(),
            project_id: Uuid::nil().to_string(),
            record: UserOverrideRecord {
                override_user_id: ANA.to_string(),
                route_alerts_to_user_id: cover.map(|cover| cover.to_string()),
                on_call_duty_policy_id: None,
                on_call_duty_policy_schedule_id: None,
                starts_at: now() - Duration::hours(1),
                ends_at: now() + Duration::hours(2),
                cover_is_no_member: !is_member,
            },
        }
    }

    /// The same for one policy.
    fn of(policy: &str, mut entry: StoredUserOverride) -> StoredUserOverride {
        entry.record.on_call_duty_policy_id = Some(policy.to_string());
        entry
    }

    /// `person` is on call, on a turn of their own unless an override `gave` it to them.
    fn on_call(person: Uuid, gave: &str) -> StoredRoster {
        StoredRoster {
            current_user_id: Some(person),
            turn_key: Some(format!("{person}|{gave}|layer|1800000000000")),
            ..StoredRoster::default()
        }
    }

    /// Who was to cover for whoever `roster` has on call for Payments at `at`, until how many hours
    /// from now, and how many notes there are of it.
    fn told(
        overrides: &[StoredUserOverride],
        roster: &StoredRoster,
        at: DateTime<Utc>,
    ) -> Option<(Uuid, i64, usize)> {
        let context = OverrideContext::in_schedule(ROTA).for_policy(Some(PAYMENTS));
        let without = WithoutCover::of(overrides, context, roster, at)?;
        assert!(without.is_news);
        let hours = (without.until - now()).num_hours();
        Some((without.cover, hours, without.untold.len()))
    }

    #[test]
    fn whoever_stays_on_call_was_to_be_covered_by_somebody_whom_nothing_pages() {
        let overrides = [away(11, Some(IVY), false)];
        let ana = on_call(ANA, "");
        assert_eq!(told(&overrides, &ana, now()), Some((IVY, 2, 1)));
        // Not before it begins, nor as it ends.
        assert_eq!(told(&overrides, &ana, now() - Duration::hours(2)), None);
        assert_eq!(told(&overrides, &ana, now() + Duration::hours(2)), None);
        // Somebody else is on call, or nobody is, or Ana covers for somebody themselves.
        assert_eq!(told(&overrides, &on_call(CAROL, ""), now()), None);
        assert_eq!(told(&overrides, &StoredRoster::default(), now()), None);
        let covering = on_call(ANA, "cover:carol");
        assert_eq!(told(&overrides, &covering, now()), None);
        // It is for another policy.
        assert_eq!(
            told(&[of("search", away(11, Some(IVY), false))], &ana, now()),
            None
        );
        // Nobody is away without one.
        assert_eq!(told(&[], &ana, now()), None);
        assert_eq!(told(&[away(11, Some(CAROL), true)], &ana, now()), None);
        assert_eq!(told(&[away(11, None, true)], &ana, now()), None);
    }

    /// The narrowest is named, and each is noted: none of them is told again as another one ends.
    #[test]
    fn several_such_covers_are_told_of_as_one() {
        let overrides = [
            away(11, Some(IVY), false),
            of(PAYMENTS, away(12, Some(DAN), false)),
            of("search", away(13, Some(IVY), false)),
        ];
        assert_eq!(
            told(&overrides, &on_call(ANA, ""), now()),
            Some((DAN, 2, 2))
        );
    }

    #[test]
    fn a_note_is_of_one_override_its_cover_and_its_start() {
        let entry = away(11, Some(IVY), false);
        let first = note(&entry, IVY);
        assert_eq!(
            first.as_deref(),
            Some("without-cover:00000000-0000-0000-0000-00000000000b:00000000-0000-0000-0000-000000000003:1799996400")
        );
        let mut later = entry.clone();
        later.record.ends_at += Duration::hours(1);
        assert_eq!(note(&later, IVY), first);
        later.record.starts_at += Duration::minutes(1);
        assert_ne!(note(&later, IVY), first);
        assert_ne!(note(&entry, DAN), first);
        assert_ne!(note(&away(12, Some(IVY), false), IVY), first);
    }
}
