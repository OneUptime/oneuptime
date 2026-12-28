//! What a change of a record's state may do: where it may move (`StateMoveUtil`) and what its
//! author may send with it. Who may read a private record, and how a record's number is written
//! (`NumberPrefixUtil`).

use crate::state::{
    holds_any_of, holds_any_permission, DomainError, PrivacyScope, StateDefinition,
    StateTimelineRecordKind,
};
use ou_db_pg::{InteractionProps, UserType};
use serde::{Deserialize, Serialize};

// ============================================================================
// StateMoveUtil (`packages/Common/Utils/StateMove.ts` exact parity)
// ============================================================================

/// Minimal state representation for `StateMoveUtil` checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateMoveState {
    /// State UUID.
    pub id: String,
    /// Human-readable state name.
    pub name: String,
    /// Strict ordering position (ascending). `None` if unplaced.
    pub order: Option<i32>,
}

impl From<&StateDefinition> for StateMoveState {
    fn from(s: &StateDefinition) -> Self {
        Self {
            id: s.id.trim().to_lowercase(),
            name: s.name.clone(),
            order: s.order,
        }
    }
}

impl StateMoveState {
    /// The state `id`, with the name and the place it has among `states`, those of its project. One
    /// that is not among them has neither, and is compared by its id alone.
    pub(crate) fn among(states: &[StateDefinition], id: &str) -> Self {
        let id = id.trim().to_lowercase();
        let state = states.iter().map(Self::from).find(|state| state.id == id);
        state.unwrap_or(Self {
            id,
            name: String::new(),
            order: None,
        })
    }
}

/// Forward-only state move rules shared across incidents, alerts, episodes, and maintenance.
#[derive(Debug, Default)]
pub struct StateMoveUtil;

impl StateMoveUtil {
    const fn subject(record: StateTimelineRecordKind) -> &'static str {
        match record {
            StateTimelineRecordKind::Incident => "Incident",
            StateTimelineRecordKind::Alert => "Alert",
            StateTimelineRecordKind::IncidentEpisode | StateTimelineRecordKind::AlertEpisode => {
                "Episode"
            }
            StateTimelineRecordKind::ScheduledMaintenance => "Scheduled Maintenance",
        }
    }

    const fn list_name(record: StateTimelineRecordKind) -> &'static str {
        match record {
            StateTimelineRecordKind::Incident | StateTimelineRecordKind::IncidentEpisode => {
                "incident states"
            }
            StateTimelineRecordKind::Alert | StateTimelineRecordKind::AlertEpisode => {
                "alert states"
            }
            StateTimelineRecordKind::ScheduledMaintenance => "scheduled maintenance states",
        }
    }

    /// Compares two states by `order`: `Some(true)` if `to` is strictly after `from`,
    /// `Some(false)` if `to.order <= from.order`, `None` when either state has no order.
    pub const fn is_after(to: &StateMoveState, from: &StateMoveState) -> Option<bool> {
        match (to.order, from.order) {
            (Some(to_ord), Some(from_ord)) => Some(to_ord > from_ord),
            _ => None,
        }
    }

    /// Why a record cannot be in the state `to` after `from` and before `next`, the states either
    /// side of it on its timeline, if it cannot. A record never stays in one state twice, and moves
    /// down its list of states only: from `from` to `to`, unless a grouping rule opens an episode
    /// again with it, and from there to `next`, unless `next` is such a step back itself.
    pub fn get_move_refusal(
        record: StateTimelineRecordKind,
        from: Option<&StateMoveState>,
        to: &StateMoveState,
        next: Option<&StateMoveState>,
        is_grouping_rule_reopen: bool,
    ) -> Option<String> {
        let subject = Self::subject(record);
        let is_same = |one: &StateMoveState, other: &StateMoveState| {
            let id = one.id.trim();
            !id.is_empty() && id.eq_ignore_ascii_case(other.id.trim())
        };
        let goes_back = |from: &StateMoveState, to: &StateMoveState| {
            (Self::is_after(to, from) == Some(false)).then(|| {
                format!(
                    "{subject} cannot transition to {to} state from {from} state because {to} is before {from} in the order of {list_name}.",
                    to = to.name,
                    from = from.name,
                    list_name = Self::list_name(record),
                )
            })
        };

        if let Some(from) = from {
            if is_same(from, to) {
                return Some(format!("{subject} state cannot be same as previous state."));
            }
            if let Some(refusal) = goes_back(from, to).filter(|_| !is_grouping_rule_reopen) {
                return Some(refusal);
            }
        }
        let next = next?;
        if is_same(to, next) {
            return Some(format!("{subject} state cannot be same as next state."));
        }
        let is_next_a_step_back = from.is_some_and(|from| goes_back(from, next).is_some());
        goes_back(to, next).filter(|_| !is_next_a_step_back)
    }
}

// ============================================================================
// Single-Row & Retention Delete Semantics (`StateTimelineRowDelete.ts`)
// ============================================================================

/// Exact `ONLY_STATE_DELETE_MESSAGES` refusal message when attempting to delete the sole row.
pub const fn only_state_delete_message(record: StateTimelineRecordKind) -> &'static str {
    match record {
        StateTimelineRecordKind::Incident => {
            "The incident's only state can't be deleted: an incident always has a state. To change it, add a new state."
        }
        StateTimelineRecordKind::Alert => {
            "The alert's only state can't be deleted: an alert always has a state. To change it, add a new state."
        }
        StateTimelineRecordKind::ScheduledMaintenance => {
            "The event's only state can't be deleted: a maintenance event always has a state. To change it, add a new state."
        }
        StateTimelineRecordKind::IncidentEpisode | StateTimelineRecordKind::AlertEpisode => {
            "The episode's only state can't be deleted: an episode always has a state. To change it, add a new state."
        }
    }
}

/// What an update of a state timeline is refused with that gives the latest row of a record another
/// state: the record would stay in the one it is in.
pub(crate) fn current_state_update_message(record: StateTimelineRecordKind) -> String {
    let it = match record {
        StateTimelineRecordKind::Incident => "incident",
        StateTimelineRecordKind::Alert => "alert",
        StateTimelineRecordKind::IncidentEpisode | StateTimelineRecordKind::AlertEpisode => {
            "episode"
        }
        StateTimelineRecordKind::ScheduledMaintenance => "event",
    };
    format!("The {it}'s current state can't be changed on its timeline. To take it back, delete it: the {it} goes back to the state before. To move the {it} on, add a new state.")
}

/// The permissions that post a state change's private note, its public note, and
/// write its root cause, for each record kind: the create lists of the note models
/// (`IncidentInternalNote`, `AlertInternalNote`, `IncidentEpisodeInternalNote`,
/// `AlertEpisodeInternalNote`, `IncidentPublicNote`, `ScheduledMaintenancePublicNote`)
/// and the update list of the `rootCause` column of `Incident` and `Alert`. `None` where
/// Node takes no such side effect: a scheduled maintenance posts no private note, only
/// incidents and scheduled maintenance post a public note, and only incidents and alerts
/// take a root cause.
type SideEffectPermissions = (
    Option<&'static [&'static str]>,
    Option<&'static [&'static str]>,
    Option<&'static [&'static str]>,
);

const fn side_effect_permissions(record_kind: StateTimelineRecordKind) -> SideEffectPermissions {
    const INCIDENT_ROOT_CAUSE: &[&str] = &[
        "ProjectOwner",
        "ProjectAdmin",
        "ProjectMember",
        "IncidentAdmin",
        "IncidentMember",
        "EditProjectIncident",
    ];
    match record_kind {
        StateTimelineRecordKind::Incident => (
            Some(&[
                "ProjectOwner",
                "ProjectAdmin",
                "ProjectMember",
                "IncidentAdmin",
                "IncidentMember",
                "CreateIncidentInternalNote",
            ]),
            Some(&[
                "ProjectOwner",
                "ProjectAdmin",
                "ProjectMember",
                "IncidentAdmin",
                "IncidentMember",
                "CreateIncidentPublicNote",
            ]),
            Some(INCIDENT_ROOT_CAUSE),
        ),
        StateTimelineRecordKind::Alert => (
            Some(&[
                "ProjectOwner",
                "ProjectAdmin",
                "ProjectMember",
                "AlertAdmin",
                "AlertMember",
                "CreateAlertInternalNote",
            ]),
            None,
            Some(&[
                "ProjectOwner",
                "ProjectAdmin",
                "ProjectMember",
                "AlertAdmin",
                "AlertMember",
                "EditAlert",
            ]),
        ),
        StateTimelineRecordKind::IncidentEpisode => (
            Some(&[
                "ProjectOwner",
                "ProjectAdmin",
                "ProjectMember",
                "IncidentAdmin",
                "IncidentMember",
                "CreateIncidentEpisodeInternalNote",
            ]),
            Some(&[
                "ProjectOwner",
                "ProjectAdmin",
                "ProjectMember",
                "IncidentAdmin",
                "IncidentMember",
                "CreateIncidentEpisodePublicNote",
            ]),
            Some(&[
                "ProjectOwner",
                "ProjectAdmin",
                "ProjectMember",
                "IncidentAdmin",
                "IncidentMember",
                "EditIncidentEpisode",
            ]),
        ),
        StateTimelineRecordKind::AlertEpisode => (
            Some(&[
                "ProjectOwner",
                "ProjectAdmin",
                "ProjectMember",
                "AlertAdmin",
                "AlertMember",
                "CreateAlertEpisodeInternalNote",
            ]),
            None,
            Some(&[
                "ProjectOwner",
                "ProjectAdmin",
                "ProjectMember",
                "AlertAdmin",
                "AlertMember",
                "EditAlertEpisode",
            ]),
        ),
        StateTimelineRecordKind::ScheduledMaintenance => (
            Some(&[
                "ProjectOwner",
                "ProjectAdmin",
                "ProjectMember",
                "ScheduledMaintenanceAdmin",
                "ScheduledMaintenanceMember",
                "CreateScheduledMaintenanceInternalNote",
            ]),
            Some(&[
                "ProjectOwner",
                "ProjectAdmin",
                "ProjectMember",
                "ScheduledMaintenanceAdmin",
                "ScheduledMaintenanceMember",
                "CreateScheduledMaintenancePublicNote",
            ]),
            None,
        ),
    }
}

// ============================================================================
// Private Record Related-Record Privacy Filter
// ============================================================================

/// Whether the caller may read a record with this privacy, by Node's rule for a
/// private record held in memory (`PrivacyFilterUtil.canReadPrivateRecordWithOwners`):
/// - a record that is not private, by anyone who reads the project;
/// - a private one, by a caller who sees every private record of the project
///   (`should_bypass_record_privacy`);
/// - or by a person (no workflow's step, no API key) who owns it, or who is on one of
///   its owner teams: `caller_team_ids` are the teams whose invitation the caller has
///   accepted.
pub fn can_access_related_record(
    privacy: &PrivacyScope,
    project_id: &str,
    props: &InteractionProps,
    caller_team_ids: &[String],
) -> bool {
    if !privacy.is_private || should_bypass_record_privacy(project_id, props) {
        return true;
    }
    if props.user_type == UserType::Workflow {
        return false;
    }
    let Some(uid) = props.user_id.as_deref() else {
        return false;
    };
    if privacy
        .owner_user_ids
        .iter()
        .any(|o| o.eq_ignore_ascii_case(uid))
    {
        return true;
    }
    privacy
        .owner_team_ids
        .iter()
        .any(|t| caller_team_ids.iter().any(|c| c.eq_ignore_ascii_case(t)))
}

/// `PrivacyFilterUtil.shouldBypassRecordPrivacy`: root and master admins see every
/// private record; a workflow's step never does, though it acts as a project admin
/// (#8914); nor does a request that names no project or reads across projects,
/// whose private records are read by their owners alone. Anyone else does when it
/// holds Project Owner or Project Admin by a grant that reaches the whole project,
/// with no block on either (`holdsAnyOf` with `projectWideOnly`).
///
/// Node reads that grant in the project the request names (`tenantid`); every caller
/// here passes that project as `project_id`, or reads across projects, where no grant
/// counts.
fn should_bypass_record_privacy(project_id: &str, props: &InteractionProps) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
    if props.user_type == UserType::Workflow
        || props.normalized_tenant_id().is_none()
        || props.is_multi_tenant_request
    {
        return false;
    }
    holds_any_of(props, project_id, &["ProjectOwner", "ProjectAdmin"], true)
}

// ============================================================================
// The number of a record (`NumberPrefix.ts`)
// ============================================================================

/// How a record's number is written with its project's prefix (`NumberPrefixUtil`).
#[derive(Debug, Default)]
pub struct NumberPrefixUtil;

impl NumberPrefixUtil {
    /// Default fallback prefix when none is configured.
    pub const DEFAULT_PREFIX: &'static str = "#";

    /// Formats `number` with `prefix` as stored (untrimmed, as `formatNumber` does), falling
    /// back to `"#<number>"` when `prefix` is absent or empty.
    pub fn format_number(prefix: Option<&str>, number: i64) -> String {
        match prefix.filter(|s| !s.is_empty()) {
            Some(p) => format!("{p}{number}"),
            None => format!("{}{number}", Self::DEFAULT_PREFIX),
        }
    }
}

// ============================================================================
// What is sent with a change of state
// ============================================================================

/// What is sent with a change of state. Its author must be allowed to write each part of it, or
/// the change is refused ([`assert_side_effect_permissions`]).
#[derive(Debug, Clone, Default)]
pub struct StateTransitionSideEffects {
    /// Optional internal/private note markdown to attach (`privateNote`).
    pub private_note: Option<String>,
    /// Optional legacy alert internal note markdown (`internalNote`, `StateChangeNote.legacyAlertInternalNoteKey`).
    pub legacy_internal_note: Option<String>,
    /// Optional public note markdown to attach.
    pub public_note: Option<String>,
    /// Optional root cause to write (`writtenRootCause`).
    pub written_root_cause: Option<String>,
}

impl StateTransitionSideEffects {
    /// Whether any private/internal note was supplied with the state change.
    pub fn has_private_note(&self) -> bool {
        self.legacy_internal_note.is_some() || self.private_note.is_some()
    }

    /// Private/internal notes to post, in Node's order (`internalNote` then `privateNote`).
    pub fn private_notes(&self) -> Vec<&str> {
        self.legacy_internal_note
            .as_deref()
            .into_iter()
            .chain(self.private_note.as_deref())
            .collect()
    }
}

/// Refuses a state change whose note or root cause the caller may not write, before
/// anything of the change is read or written (`StateChangeNote.assertCallerMayPost`,
/// `StateChangePublicNote.assertCallerMayPost`, `StateChangeRootCause.assertCallerMayWrite`).
/// Each is asked of the list its own model gives (`side_effect_permissions`); one the
/// record kind does not take is not asked, as Node posts none.
///
/// Node asks the whole model permission check (`ModelPermission`) and words its refusal
/// with the titles of the permissions that would allow it. That check is not ported:
/// this asks `holds_any_permission` of the same list and says what was refused.
pub fn assert_side_effect_permissions(
    record_kind: StateTimelineRecordKind,
    project_id: &str,
    props: &InteractionProps,
    side_effects: &StateTransitionSideEffects,
) -> Result<(), DomainError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    let (private_note, public_note, root_cause) = side_effect_permissions(record_kind);
    let asked = [
        (
            side_effects.has_private_note(),
            private_note,
            "You do not have permission to add an internal note with this state change.",
        ),
        (
            side_effects.public_note.is_some(),
            public_note,
            "You do not have permission to add a public note with this state change.",
        ),
        (
            side_effects.written_root_cause.is_some(),
            root_cause,
            "You do not have permission to update the root cause with this state change.",
        ),
    ];
    for (is_asked, permissions, refusal) in asked {
        if let Some(permissions) = permissions.filter(|_| is_asked) {
            if !holds_any_permission(props, project_id, permissions) {
                return Err(DomainError::NotAuthorized(refusal.to_string()));
            }
        }
    }
    Ok(())
}
