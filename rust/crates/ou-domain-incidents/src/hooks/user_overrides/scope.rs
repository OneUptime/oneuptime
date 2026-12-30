//! Where a user override applies: on one on-call schedule, on one policy, or everywhere.

use super::*;

/// An override that names a schedule and a policy: which of the two it means is not said.
pub(crate) const USER_OVERRIDE_ONE_SCOPE_REFUSAL: &str = "A user override is on an on-call schedule or on an on-call policy, not on both. Name the schedule to cover only their shifts there, whichever policies use it. Name the policy to cover every page from that policy.";

/// Where an override applies, with the id of what it is on in lower case. Listed the narrowest
/// first, which is the order they are used in where several cover one turn
/// (`UserOverrideRecord::precedence`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Scope {
    /// The person's shifts on this on-call schedule, whichever policies page it.
    Schedule(String),
    /// The pages of this on-call policy.
    Policy(String),
    /// Every page (a global override).
    Global,
}

impl Scope {
    /// The scope of an override on `schedule_id` or on `policy_id`: the schedule, on a row that
    /// says both, which no write leaves.
    fn new(schedule_id: Option<String>, policy_id: Option<String>) -> Self {
        match (schedule_id, policy_id) {
            (Some(schedule), _) => Self::Schedule(schedule.to_lowercase()),
            (None, Some(policy)) => Self::Policy(policy.to_lowercase()),
            (None, None) => Self::Global,
        }
    }

    /// Of an override as a row of the table holds it.
    pub(super) fn of_row(row: &PgRow) -> Self {
        let id_in = |column: &str| row.get(column).and_then(read_id);
        Self::new(
            id_in("onCallDutyPolicyScheduleId"),
            id_in("onCallDutyPolicyId"),
        )
    }

    /// The schedule it is on.
    pub(super) fn schedule_id(&self) -> Option<&str> {
        match self {
            Self::Schedule(id) => Some(id),
            _ => None,
        }
    }

    /// The policy it is on.
    pub(super) fn policy_id(&self) -> Option<&str> {
        match self {
            Self::Policy(id) => Some(id),
            _ => None,
        }
    }

    /// What names it in a row of the table: nothing for a global one.
    pub(super) fn columns(&self) -> Option<(&'static str, &str)> {
        match self {
            Self::Schedule(id) => Some(("onCallDutyPolicyScheduleId", id)),
            Self::Policy(id) => Some(("onCallDutyPolicyId", id)),
            Self::Global => None,
        }
    }
}

/// Where the override a write adds applies, under either name of each column. One that names a
/// schedule and a policy is refused, rather than read as either.
pub(super) fn scope_of_write(data: &PgRow) -> Result<Scope, DbError> {
    let schedule = read_consistent(
        data,
        &["onCallDutyPolicyScheduleId", "onCallDutyPolicySchedule"],
        "On-Call Schedule",
    )?;
    let policy = read_consistent(
        data,
        &["onCallDutyPolicyId", "onCallDutyPolicy"],
        "On-Call Policy",
    )?;
    if schedule.is_some() && policy.is_some() {
        return refuse(USER_OVERRIDE_ONE_SCOPE_REFUSAL);
    }
    Ok(Scope::new(schedule, policy))
}

/// Whether one of `rows` of the table is a global override.
pub(super) fn is_any_global(rows: &[PgRow]) -> bool {
    rows.iter().any(|row| Scope::of_row(row) == Scope::Global)
}
