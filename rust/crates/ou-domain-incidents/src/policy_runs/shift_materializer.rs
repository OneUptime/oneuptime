//! Every shift of some on-call schedules over a window, one person each, with what a shift
//! reminder says of it: Node's `OnCallShiftMaterializer.materializeForSchedules` over
//! `OnCallDutyPolicyScheduleService.getResolvedShiftSegmentsForSchedules`, and the schedules a
//! group of people can hold a shift on (`getCandidateScheduleIdsForUsers`).
//!
//! Per schedule:
//!
//! 1. its layers are worked out over the window and two rotation periods (or a day) either
//!    side, so a shift that overlaps the window keeps its true start;
//! 2. the overrides of its people are applied in the roster's context: the policy it is
//!    attached to when it is attached to exactly one, global overrides only otherwise;
//! 3. the segments overlapping the window become shifts: one person, one override, one layer
//!    and one rotation period each, with Node's minute-aligned seams;
//! 4. attached to two or more policies with a policy-scoped override, each such policy's
//!    resolution is compared with the roster's, and every shift during which that policy pages
//!    somebody else is a shift of its own (`policyVariantOf`).
//!
//! Each person is named as the schedule's project names them: someone only invited by the
//! name typed for them, else the address they were invited at (`PendingInviteeProfiles`).
//!
//! Each shift carries what a calendar entry says of it as well: the layer it comes from, the
//! override that put its person there (when, and for which policy), and the schedule's last
//! edit and `shiftConfigVersion` (`lastModifiedAt`, `shiftConfigVersion`).

use crate::escalation::schedule_layer_inputs;
use crate::schedule_math::{
    group_events_into_timeline_shifts, LayerInput, ScheduleEvent, ScheduleResolution,
    SimulationCaps, TimelineShift, UserOverrideRecord,
};
use crate::setup_health::schedule::expansion_window;
use crate::state::{DomainError, OnCallStore, StoredUserOverride};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// What a person with neither a name nor an address is called
/// (`OnCallCalendarFeedUtil.FALLBACK_USER_NAME`).
pub const FALLBACK_USER_NAME: &str = "Unnamed user";

/// A rule of a policy that pages whoever is on call in the schedule
/// (`MaterializedShiftPolicy`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShiftPolicy {
    /// The policy.
    pub policy_id: Uuid,
    /// Its name.
    pub policy_name: String,
    /// The escalation rule.
    pub rule_id: Option<Uuid>,
    /// Its name.
    pub rule_name: String,
    /// Its place in the policy.
    pub rule_order: i64,
}

/// Whom a shift's person covers for (`MaterializedShiftOverride`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShiftOverride {
    /// Who the rotation put there.
    pub original_user_id: String,
    /// Their name, as the project names them.
    pub original_user_name: String,
    /// When the override that put the shift's person there starts (`overrideStartsAt`).
    pub override_starts_at: DateTime<Utc>,
    /// When it ends (`overrideEndsAt`).
    pub override_ends_at: DateTime<Utc>,
    /// The policy it is for; none for a global override (`onCallDutyPolicyId`).
    pub on_call_duty_policy_id: Option<String>,
    /// Whether it names nobody: the rotation's person is away and the next one who is not
    /// has the turn (`isSkip`).
    pub is_skip: bool,
}

/// The policy a shift is a shift of only, when that policy pages somebody else than the
/// roster then (`MaterializedShiftPolicyVariant`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShiftPolicyVariant {
    /// The policy.
    pub policy_id: Uuid,
    /// Its name.
    pub policy_name: String,
    /// Who the roster pages instead at the shift's start (`globalUserId`): the person it has
    /// on call then, else the one the override puts aside, else the shift's own; lower-cased.
    /// Empty on the policy itself, before a shift of it is worked out.
    #[serde(default)]
    pub global_user_id: String,
}

/// One person on call in one schedule for one stretch of time (`MaterializedShift`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MaterializedShift {
    /// The schedule's project.
    pub project_id: Uuid,
    /// The schedule.
    pub schedule_id: Uuid,
    /// Its name.
    pub schedule_name: String,
    /// The zone it is set in, when it has one.
    pub schedule_timezone: Option<String>,
    /// Who is on call, lower-cased.
    pub user_id: String,
    /// Their name, as the project names them.
    pub user_name: String,
    /// When it starts, seam-normalised.
    pub start: DateTime<Utc>,
    /// When it ends (exclusive).
    pub end: DateTime<Utc>,
    /// The layer the shift comes from, when it has one (`layerId`).
    pub layer_id: Option<String>,
    /// That layer's name, when it has one (`layerName`).
    pub layer_name: Option<String>,
    /// Whom they cover for, when an override put them there.
    pub override_of: Option<ShiftOverride>,
    /// The policy it is a shift of only, when that policy pages somebody else than the
    /// roster then (`policyVariantOf`).
    pub policy_variant_of: Option<ShiftPolicyVariant>,
    /// The rules that page the schedule, ordered by policy name, policy, rule order and rule.
    pub policies: Vec<ShiftPolicy>,
    /// The schedule's last edit ([`MaterializedSchedule::last_modified_at`]).
    pub last_modified_at: DateTime<Utc>,
    /// The schedule's `shiftConfigVersion`.
    pub shift_config_version: i64,
}

/// A schedule that was worked out (`MaterializedScheduleInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaterializedSchedule {
    /// The schedule.
    pub schedule_id: Uuid,
    /// Its name.
    pub schedule_name: String,
    /// Its project.
    pub project_id: Uuid,
    /// The zone it is set in, when it has one.
    pub schedule_timezone: Option<String>,
    /// Whether working it out hit the engine's cap, so its shifts may be incomplete.
    pub truncated: bool,
    /// The rules that page it.
    pub attached_policies: Vec<ShiftPolicy>,
    /// Its `shiftConfigVersion`, which moves on with every change to who is on call in it.
    pub shift_config_version: i64,
    /// When what its shifts are worked out from last changed (`lastModifiedAt`): the latest
    /// edit of its layers, the people in them, the rules that page it and the overrides that
    /// took part, never of the schedule's own row, which every roster refresh moves on; when
    /// it has none of those, when it was created.
    pub last_modified_at: DateTime<Utc>,
}

/// A person a shift names (`MaterializedUserInfo`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShiftPerson {
    /// Their name, as the project names them.
    pub user_name: String,
    /// Their address.
    pub email: Option<String>,
    /// The zone they chose.
    pub timezone: Option<String>,
    /// The clock they chose (`clockFormat`).
    pub clock_format: Option<String>,
}

/// The shifts of some schedules over a window (`MaterializeResult`).
#[derive(Debug, Clone, Default)]
pub struct Materialized {
    /// Every shift, by start.
    pub shifts: Vec<MaterializedShift>,
    /// The schedules worked out.
    pub schedules: Vec<MaterializedSchedule>,
    /// The people they name, by lower-cased user id.
    pub people: HashMap<String, ShiftPerson>,
    /// Each schedule's layers as they were worked out (`layerProps`), by schedule.
    pub layers: HashMap<Uuid, Vec<LayerInput>>,
}

impl Materialized {
    /// The shifts `user_id` is on call for (`filterShiftsForUser`).
    pub fn shifts_of<'a>(
        &'a self,
        user_id: &'a str,
    ) -> impl Iterator<Item = &'a MaterializedShift> {
        self.shifts
            .iter()
            .filter(move |shift| shift.user_id.eq_ignore_ascii_case(user_id))
    }
}

fn db_err(err: sqlx::Error) -> DomainError {
    DomainError::Internal(err.to_string())
}

/// The schedules each of `user_ids` can hold a shift on in `project_id` between
/// `window_start` and `window_end` (`getCandidateScheduleIdsForUsers` with
/// `includeCoveringShifts`): those whose layers have them, and those of the people they
/// cover for through an override overlapping the window. Every user has an entry.
pub async fn candidate_schedule_ids_for_users(
    pool: &PgPool,
    project_id: Uuid,
    user_ids: &[Uuid],
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
) -> Result<HashMap<Uuid, Vec<Uuid>>, DomainError> {
    let mut candidates: HashMap<Uuid, Vec<Uuid>> =
        user_ids.iter().map(|id| (*id, Vec::new())).collect();
    if user_ids.is_empty() {
        return Ok(candidates);
    }
    let own: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT "userId", "onCallDutyPolicyScheduleId" FROM "OnCallDutyPolicyScheduleLayerUser"
           WHERE "userId" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL
             AND "onCallDutyPolicyScheduleId" IS NOT NULL"#,
    )
    .bind(user_ids)
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    for (user_id, schedule_id) in own {
        if let Some(list) = candidates.get_mut(&user_id) {
            list.push(schedule_id);
        }
    }

    // Who each of them covers for: substitute -> the people they stand in for.
    let covering: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT "routeAlertsToUserId", "overrideUserId" FROM "OnCallDutyPolicyUserOverride"
           WHERE "routeAlertsToUserId" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL
             AND "overrideUserId" IS NOT NULL
             AND "startsAt" <= $4 AND "endsAt" >= $3"#,
    )
    .bind(user_ids)
    .bind(project_id)
    .bind(window_start)
    .bind(window_end)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let mut covered_by: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    for (substitute, covered) in covering {
        if candidates.contains_key(&substitute) {
            covered_by.entry(covered).or_default().insert(substitute);
        }
    }
    if !covered_by.is_empty() {
        let covered_ids: Vec<Uuid> = covered_by.keys().copied().collect();
        let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "userId", "onCallDutyPolicyScheduleId" FROM "OnCallDutyPolicyScheduleLayerUser"
               WHERE "userId" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL
                 AND "onCallDutyPolicyScheduleId" IS NOT NULL"#,
        )
        .bind(&covered_ids)
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(db_err)?;
        for (covered, schedule_id) in rows {
            for substitute in covered_by.get(&covered).into_iter().flatten() {
                if let Some(list) = candidates.get_mut(substitute) {
                    list.push(schedule_id);
                }
            }
        }
    }
    for list in candidates.values_mut() {
        let mut seen = HashSet::new();
        list.retain(|id| seen.insert(*id));
    }
    Ok(candidates)
}

/// The rules that page `schedule_id` (`toAttachedPolicies`): each (policy, rule) once, but not
/// a rule that pages the next person in the rotation, nor one of an archived policy, which pages
/// nobody, ordered by policy name, policy, rule order and rule.
pub async fn attached_policies(
    pool: &PgPool,
    schedule_id: Uuid,
) -> Result<Vec<ShiftPolicy>, DomainError> {
    // The policy, its name, the rule, its name and its place.
    type AttachmentRow = (
        Uuid,
        Option<String>,
        Option<Uuid>,
        Option<String>,
        Option<i32>,
    );
    let rows: Vec<AttachmentRow> = sqlx::query_as(
        r#"SELECT a."onCallDutyPolicyId", p."name", a."onCallDutyPolicyEscalationRuleId",
                      r."name", r."order"
               FROM "OnCallDutyPolicyEscalationRuleSchedule" a
               LEFT JOIN "OnCallDutyPolicy" p
                 ON p."_id" = a."onCallDutyPolicyId" AND p."deletedAt" IS NULL
               LEFT JOIN "OnCallDutyPolicyEscalationRule" r
                 ON r."_id" = a."onCallDutyPolicyEscalationRuleId" AND r."deletedAt" IS NULL
               WHERE a."onCallDutyPolicyScheduleId" = $1 AND a."deletedAt" IS NULL
                 AND a."onCallDutyPolicyId" IS NOT NULL
                 AND COALESCE(a."pageNextInRotation", false) = false
                 AND NOT COALESCE(p."isArchived", false)
               ORDER BY a."createdAt", a."_id""#,
    )
    .bind(schedule_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let mut seen = HashSet::new();
    let mut policies: Vec<ShiftPolicy> = Vec::new();
    for (policy_id, policy_name, rule_id, rule_name, rule_order) in rows {
        if !seen.insert((policy_id, rule_id)) {
            continue;
        }
        policies.push(ShiftPolicy {
            policy_id,
            policy_name: policy_name.unwrap_or_default(),
            rule_id,
            rule_name: rule_name.unwrap_or_default(),
            rule_order: i64::from(rule_order.unwrap_or(0)),
        });
    }
    policies.sort_by(|a, b| {
        a.policy_name
            .cmp(&b.policy_name)
            .then_with(|| a.policy_id.to_string().cmp(&b.policy_id.to_string()))
            .then_with(|| a.rule_order.cmp(&b.rule_order))
            .then_with(|| {
                let id = |rule: Option<Uuid>| rule.map(|id| id.to_string()).unwrap_or_default();
                id(a.rule_id).cmp(&id(b.rule_id))
            })
    });
    Ok(policies)
}

/// The overrides that bear on a schedule over its expansion (`selectOverridesForSchedule`):
/// of its people, overlapping it, and global or of `policy_id`.
fn overrides_in_context<'a>(
    overrides: &'a [StoredUserOverride],
    schedule_users: &HashSet<String>,
    expansion_start: DateTime<Utc>,
    expansion_end: DateTime<Utc>,
    policy_id: Option<&str>,
) -> Vec<&'a StoredUserOverride> {
    overrides
        .iter()
        .filter(|item| {
            item.record.starts_at <= expansion_end && item.record.ends_at >= expansion_start
        })
        .filter(|item| schedule_users.contains(&item.record.override_user_id.to_ascii_lowercase()))
        .filter(|item| match item.record.on_call_duty_policy_id.as_deref() {
            None | Some("") => true,
            Some(scope) => policy_id.is_some_and(|policy| policy.eq_ignore_ascii_case(scope)),
        })
        .collect()
}

/// The records of `rows`, as the resolution reads them.
fn records_of(rows: &[&StoredUserOverride]) -> Vec<UserOverrideRecord> {
    rows.iter().map(|item| item.record.clone()).collect()
}

/// The policy of the override that made a shift's person cover for someone
/// (`findOverridePolicyId`): of the overrides that took part with the same two people and the
/// same times, the one for `preferred` (the policy whose variant the shift is), else none when
/// one of them is global, else the first one's.
fn override_policy_id(
    participating: &[StoredUserOverride],
    original_user_id: &str,
    substitute_user_id: &str,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
    preferred: Option<Uuid>,
) -> Option<String> {
    let scope = |record: &UserOverrideRecord| {
        record
            .on_call_duty_policy_id
            .clone()
            .filter(|policy| !policy.is_empty())
    };
    let matches: Vec<&UserOverrideRecord> = participating
        .iter()
        .map(|item| &item.record)
        .filter(|record| {
            record
                .override_user_id
                .eq_ignore_ascii_case(original_user_id)
                && record
                    .route_alerts_to_user_id
                    .as_deref()
                    .is_some_and(|substitute| substitute.eq_ignore_ascii_case(substitute_user_id))
                && record.starts_at == starts_at
                && record.ends_at == ends_at
        })
        .collect();
    if let Some(preferred) = preferred.map(|policy| policy.to_string()) {
        let found = matches.iter().find(|record| {
            record
                .on_call_duty_policy_id
                .as_deref()
                .is_some_and(|policy| policy.eq_ignore_ascii_case(&preferred))
        });
        if let Some(record) = found {
            return scope(record);
        }
    }
    // A global match wins over a scoped one for the roster.
    if matches.iter().any(|record| scope(record).is_none()) {
        return None;
    }
    matches.first().and_then(|record| scope(record))
}

/// The segments of a resolution that overlap `[window_start, window_end)`, unclipped
/// (`filterEventsOverlappingWindow`).
fn overlapping(
    events: Vec<ScheduleEvent>,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
) -> Vec<ScheduleEvent> {
    events
        .into_iter()
        .filter(|event| event.starts_at < window_end && event.ends_at > window_start)
        .collect()
}

/// The variant shifts during which the policy pages somebody else than the roster
/// (`diffPolicyVariant`), each with who the roster pages instead (`globalUserId`): the first
/// roster shift overlapping it of somebody else, else the person its override puts aside,
/// else its own. A variant shift the same person holds throughout in the roster is dropped.
fn differing_variant_shifts(
    base: &[TimelineShift],
    variant: Vec<TimelineShift>,
) -> Vec<(TimelineShift, String)> {
    variant
        .into_iter()
        .filter_map(|shift| {
            let mut overlapping = base
                .iter()
                .filter(|other| other.start < shift.end && other.end > shift.start)
                .peekable();
            let overlaps = overlapping.peek().is_some();
            let differing = overlapping
                .find(|other| !other.user_id.eq_ignore_ascii_case(&shift.user_id))
                .map(|other| other.user_id.clone());
            if overlaps && differing.is_none() {
                return None;
            }
            let global_user_id = differing
                .filter(|user| !user.is_empty())
                .or_else(|| {
                    shift
                        .override_meta
                        .as_ref()
                        .map(|meta| meta.original_user_id.clone())
                        .filter(|user| !user.is_empty())
                })
                .unwrap_or_else(|| shift.user_id.clone())
                .to_ascii_lowercase();
            Some((shift, global_user_id))
        })
        .collect()
}

/// The people `user_ids` name, as `project_id` names them (`loadUsers` and
/// `nameUsersAsEachProjectKnowsThem`): someone only invited by the name typed for them, else
/// the address they were invited at, else their own; anyone else by their name, else their
/// address; [`FALLBACK_USER_NAME`] for neither.
pub async fn people_in_project(
    pool: &PgPool,
    project_id: Uuid,
    user_ids: &[Uuid],
) -> Result<HashMap<String, ShiftPerson>, DomainError> {
    let mut people = HashMap::new();
    if user_ids.is_empty() {
        return Ok(people);
    }
    type UserRow = (
        Uuid,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    let rows: Vec<UserRow> = sqlx::query_as(
        r#"SELECT "_id", "name", "email", "timezone", "clockFormat" FROM "User"
           WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
    )
    .bind(user_ids)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let pending: Vec<(Uuid, Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT tm."userId", tm."inviteeName", tm."inviteeEmail"
           FROM "TeamMember" tm
           WHERE tm."projectId" = $1 AND tm."userId" = ANY($2) AND tm."deletedAt" IS NULL
             AND COALESCE(tm."hasAcceptedInvitation", false) = false
             AND NOT EXISTS (
               SELECT 1 FROM "TeamMember" accepted
               WHERE accepted."projectId" = tm."projectId" AND accepted."userId" = tm."userId"
                 AND accepted."deletedAt" IS NULL AND accepted."hasAcceptedInvitation" = true)
           ORDER BY tm."createdAt" DESC"#,
    )
    .bind(project_id)
    .bind(user_ids)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let trimmed = |value: Option<String>| {
        value
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty())
    };
    let mut invited: HashMap<Uuid, (Option<String>, Option<String>)> = HashMap::new();
    for (user_id, name, email) in pending {
        let entry = invited.entry(user_id).or_insert((None, None));
        if entry.0.is_none() {
            entry.0 = trimmed(name);
        }
        if entry.1.is_none() {
            entry.1 = trimmed(email);
        }
    }
    for (user_id, name, email, timezone, clock_format) in rows {
        let email = trimmed(email);
        let name = match invited.get(&user_id) {
            Some((invitee_name, invitee_email)) => invitee_name
                .clone()
                .or_else(|| invitee_email.clone())
                .or_else(|| email.clone()),
            None => trimmed(name).or_else(|| email.clone()),
        };
        people.insert(
            user_id.to_string(),
            ShiftPerson {
                user_name: name.unwrap_or_else(|| FALLBACK_USER_NAME.to_string()),
                email,
                timezone: trimmed(timezone),
                clock_format: trimmed(clock_format),
            },
        );
    }
    Ok(people)
}

/// One schedule's layers, overrides and policies, worked out over the window.
struct Resolved {
    schedule: MaterializedSchedule,
    base: Vec<TimelineShift>,
    variants: Vec<(ShiftPolicyVariant, Vec<TimelineShift>)>,
    user_ids: HashSet<String>,
    /// The overrides that took part: the roster's, then each variant's own (`overrides`).
    participating: Vec<StoredUserOverride>,
    /// Each layer's name, by layer, where it has one (`layerName`).
    layer_names: HashMap<String, String>,
}

fn resolve_schedule(
    layers: &[LayerInput],
    overrides: &[StoredUserOverride],
    schedule: MaterializedSchedule,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
) -> Resolved {
    let mut schedule_users: HashSet<String> = HashSet::new();
    for layer in layers {
        for user in &layer.users {
            schedule_users.insert(user.to_ascii_lowercase());
        }
    }
    let mut policy_ids: Vec<Uuid> = Vec::new();
    for policy in &schedule.attached_policies {
        if !policy_ids.contains(&policy.policy_id) {
            policy_ids.push(policy.policy_id);
        }
    }
    // The roster's context: the one policy it is attached to, when there is one.
    let base_policy = match policy_ids.as_slice() {
        [only] => Some(only.to_string()),
        _ => None,
    };
    let (expansion_start, expansion_end) = if layers.is_empty() {
        (window_start, window_end)
    } else {
        expansion_window(layers, window_start, window_end)
    };
    let base_rows = overrides_in_context(
        overrides,
        &schedule_users,
        expansion_start,
        expansion_end,
        base_policy.as_deref(),
    );
    let base_overrides = records_of(&base_rows);
    let mut participating: Vec<StoredUserOverride> =
        base_rows.iter().map(|item| (*item).clone()).collect();
    let resolution = ScheduleResolution::resolve(
        layers,
        &base_overrides,
        base_policy.as_deref(),
        expansion_start,
        expansion_end,
        SimulationCaps::calendar_feed(),
    );
    let mut truncated = resolution.truncated;
    let has_events = !resolution.events.is_empty();
    let base_segments = overlapping(resolution.events, window_start, window_end);
    let mut user_ids: HashSet<String> = schedule_users.clone();
    let mut note_people = |segments: &[ScheduleEvent], overrides: &[UserOverrideRecord]| {
        for segment in segments {
            user_ids.insert(segment.user_id.to_ascii_lowercase());
        }
        for item in overrides {
            user_ids.insert(item.override_user_id.to_ascii_lowercase());
            if let Some(substitute) = item.route_alerts_to_user_id.as_deref() {
                user_ids.insert(substitute.to_ascii_lowercase());
            }
        }
    };
    note_people(&base_segments, &base_overrides);
    let base = group_events_into_timeline_shifts(&base_segments);

    let mut variants = Vec::new();
    if policy_ids.len() >= 2 && has_events {
        for policy_id in &policy_ids {
            let policy = policy_id.to_string();
            let scoped_rows: Vec<&StoredUserOverride> = overrides_in_context(
                overrides,
                &schedule_users,
                expansion_start,
                expansion_end,
                Some(&policy),
            )
            .into_iter()
            .filter(|item| {
                item.record
                    .on_call_duty_policy_id
                    .as_deref()
                    .is_some_and(|scope| !scope.is_empty())
            })
            .collect();
            if scoped_rows.is_empty() {
                continue;
            }
            let scoped = records_of(&scoped_rows);
            participating.extend(scoped_rows.iter().map(|item| (*item).clone()));
            let mut context = scoped.clone();
            context.extend(base_overrides.iter().cloned());
            let variant = ScheduleResolution::resolve(
                layers,
                &context,
                Some(&policy),
                expansion_start,
                expansion_end,
                SimulationCaps::calendar_feed(),
            );
            truncated = truncated || variant.truncated;
            let segments = overlapping(variant.events, window_start, window_end);
            note_people(&segments, &scoped);
            let policy_name = schedule
                .attached_policies
                .iter()
                .find(|attached| attached.policy_id == *policy_id)
                .map(|attached| attached.policy_name.clone())
                .unwrap_or_default();
            variants.push((
                ShiftPolicyVariant {
                    policy_id: *policy_id,
                    policy_name,
                    global_user_id: String::new(),
                },
                group_events_into_timeline_shifts(&segments),
            ));
        }
    }

    Resolved {
        schedule: MaterializedSchedule {
            truncated,
            ..schedule
        },
        base,
        variants,
        user_ids,
        participating,
        layer_names: HashMap::new(),
    }
}

fn to_shift(
    shift: &TimelineShift,
    item: &Resolved,
    people: &HashMap<String, ShiftPerson>,
    variant: Option<&ShiftPolicyVariant>,
) -> MaterializedShift {
    let schedule = &item.schedule;
    let name_of = |user_id: &str| {
        people
            .get(&user_id.to_ascii_lowercase())
            .map(|person| person.user_name.clone())
            .unwrap_or_else(|| FALLBACK_USER_NAME.to_string())
    };
    MaterializedShift {
        project_id: schedule.project_id,
        schedule_id: schedule.schedule_id,
        schedule_name: schedule.schedule_name.clone(),
        schedule_timezone: schedule.schedule_timezone.clone(),
        user_id: shift.user_id.to_ascii_lowercase(),
        user_name: name_of(&shift.user_id),
        start: shift.start,
        end: shift.end,
        layer_id: shift.layer_id.clone(),
        layer_name: shift
            .layer_id
            .as_ref()
            .and_then(|layer| item.layer_names.get(layer))
            .cloned(),
        override_of: shift.override_meta.as_ref().map(|meta| {
            let starts_at = meta.override_starts_at.unwrap_or(shift.start);
            let ends_at = meta.override_ends_at.unwrap_or(shift.end);
            // A skip names nobody to match its override by: the segment carries its scope.
            let on_call_duty_policy_id = if meta.is_skip {
                meta.on_call_duty_policy_id
                    .clone()
                    .filter(|policy| !policy.is_empty())
            } else {
                override_policy_id(
                    &item.participating,
                    &meta.original_user_id,
                    &shift.user_id,
                    starts_at,
                    ends_at,
                    variant.map(|variant| variant.policy_id),
                )
            };
            ShiftOverride {
                original_user_id: meta.original_user_id.to_ascii_lowercase(),
                original_user_name: name_of(&meta.original_user_id),
                override_starts_at: starts_at,
                override_ends_at: ends_at,
                on_call_duty_policy_id,
                is_skip: meta.is_skip,
            }
        }),
        policy_variant_of: variant.cloned(),
        policies: schedule.attached_policies.clone(),
        last_modified_at: schedule.last_modified_at,
        shift_config_version: schedule.shift_config_version,
    }
}

/// When what `schedule_id`'s shifts are worked out from last changed (`computeLastModifiedAt`):
/// the latest edit of its layers, the people in them, the rules that page it (not one that
/// pages the next person in the rotation) and of the overrides in `participating`; when it has
/// none, when the schedule was created, which never moves; else the epoch.
async fn last_modified_at(
    pool: &PgPool,
    schedule_id: Uuid,
    participating: &[StoredUserOverride],
) -> Result<DateTime<Utc>, DomainError> {
    let overrides: Vec<Uuid> = participating
        .iter()
        .filter_map(|item| Uuid::parse_str(&item.id).ok())
        .collect();
    let (latest, created): (Option<DateTime<Utc>>, Option<DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT GREATEST(
               (SELECT MAX("updatedAt") FROM "OnCallDutyPolicyScheduleLayer"
                 WHERE "onCallDutyPolicyScheduleId" = $1 AND "deletedAt" IS NULL),
               (SELECT MAX("updatedAt") FROM "OnCallDutyPolicyScheduleLayerUser"
                 WHERE "onCallDutyPolicyScheduleId" = $1 AND "deletedAt" IS NULL),
               (SELECT MAX("updatedAt") FROM "OnCallDutyPolicyEscalationRuleSchedule"
                 WHERE "onCallDutyPolicyScheduleId" = $1 AND "deletedAt" IS NULL
                   AND COALESCE("pageNextInRotation", false) = false),
               (SELECT MAX("updatedAt") FROM "OnCallDutyPolicyUserOverride"
                 WHERE "_id" = ANY($2))),
             (SELECT "createdAt" FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1)"#,
    )
    .bind(schedule_id)
    .bind(&overrides)
    .fetch_one(pool)
    .await
    .map_err(db_err)?;
    Ok(latest.or(created).unwrap_or(DateTime::UNIX_EPOCH))
}

/// Every shift of `schedule_ids` that overlaps `[window_start, window_end)`
/// (`materializeForSchedules`): a schedule that no longer exists is left out.
pub async fn materialize_for_schedules(
    pool: &PgPool,
    store: &dyn OnCallStore,
    schedule_ids: &[Uuid],
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
) -> Result<Materialized, DomainError> {
    let mut seen = HashSet::new();
    let mut overrides_by_project: BTreeMap<String, Vec<StoredUserOverride>> = BTreeMap::new();
    let mut resolved_by_project: BTreeMap<Uuid, Vec<Resolved>> = BTreeMap::new();
    let mut materialized = Materialized::default();
    for schedule_id in schedule_ids {
        if !seen.insert(*schedule_id) {
            continue;
        }
        let Some(record) = store.get_schedule(&schedule_id.to_string()).await? else {
            continue;
        };
        let Ok(project_id) = Uuid::parse_str(&record.project_id) else {
            continue;
        };
        let layers = schedule_layer_inputs(store, &record).await?;
        let project_key = project_id.to_string();
        if !overrides_by_project.contains_key(&project_key) {
            let overrides = store.list_overrides(&project_key).await?;
            overrides_by_project.insert(project_key.clone(), overrides);
        }
        let overrides = overrides_by_project
            .get(&project_key)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let schedule = MaterializedSchedule {
            schedule_id: *schedule_id,
            schedule_name: record.name.clone(),
            project_id,
            schedule_timezone: record
                .timezone
                .clone()
                .filter(|zone| !zone.trim().is_empty()),
            truncated: false,
            attached_policies: attached_policies(pool, *schedule_id).await?,
            shift_config_version: record.shift_config_version,
            last_modified_at: DateTime::UNIX_EPOCH,
        };
        let mut resolved = resolve_schedule(&layers, overrides, schedule, window_start, window_end);
        resolved.schedule.last_modified_at =
            last_modified_at(pool, *schedule_id, &resolved.participating).await?;
        resolved.layer_names = record
            .layers
            .iter()
            .filter(|layer| !layer.name.is_empty())
            .map(|layer| (layer.id.clone(), layer.name.clone()))
            .collect();
        materialized.layers.insert(*schedule_id, layers);
        resolved_by_project
            .entry(project_id)
            .or_default()
            .push(resolved);
    }

    for (project_id, resolved) in resolved_by_project {
        let user_ids: Vec<Uuid> = resolved
            .iter()
            .flat_map(|item| item.user_ids.iter())
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let people = people_in_project(pool, project_id, &user_ids).await?;
        for item in resolved {
            for shift in &item.base {
                materialized
                    .shifts
                    .push(to_shift(shift, &item, &people, None));
            }
            for (variant, shifts) in &item.variants {
                for (shift, global_user_id) in differing_variant_shifts(&item.base, shifts.clone())
                {
                    let variant = ShiftPolicyVariant {
                        global_user_id,
                        ..variant.clone()
                    };
                    materialized
                        .shifts
                        .push(to_shift(&shift, &item, &people, Some(&variant)));
                }
            }
            materialized.schedules.push(item.schedule);
        }
        for (user_id, person) in people {
            materialized.people.entry(user_id).or_insert(person);
        }
    }
    materialized
        .shifts
        .sort_by(|a, b| a.start.cmp(&b.start).then(a.end.cmp(&b.end)));
    Ok(materialized)
}
