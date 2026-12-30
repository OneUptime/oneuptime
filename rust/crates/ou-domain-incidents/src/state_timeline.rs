//! What a change of a record's state may do: where it may move (`StateMoveUtil`) and what its
//! author may send with it. Who may read a private record, and how a record's number is written
//! (`NumberPrefixUtil`).

use crate::state::{
    holds_any_of, DomainError, PrivacyScope, StateDefinition, StateTimelineRecordKind,
};
use ou_db_pg::rbac::RbacEngine;
use ou_db_pg::{find_table, DatabaseRequestType, InteractionProps, UserType};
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

/// The models that store the side effects sent with a state change for `record_kind`:
/// `(record_column, internal_note_table, public_note_table, root_cause_table)`.
/// `None` where the kind takes no such side effect (alerts have no public notes; scheduled
/// maintenance has no root cause).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateChangeSideEffectModels {
    /// Foreign-key column on the note tables naming the parent record.
    pub record_column: &'static str,
    /// Internal / private note table.
    pub internal_note_table: &'static str,
    /// Public note table, if this record kind supports public notes.
    pub public_note_table: Option<&'static str>,
    /// Parent record table whose `rootCause` column is updated, if supported.
    pub root_cause_table: Option<&'static str>,
}

/// Returns the model tables that store each side effect of a state change for `record_kind`.
pub const fn side_effect_models(
    record_kind: StateTimelineRecordKind,
) -> StateChangeSideEffectModels {
    match record_kind {
        StateTimelineRecordKind::Incident => StateChangeSideEffectModels {
            record_column: "incidentId",
            internal_note_table: "IncidentInternalNote",
            public_note_table: Some("IncidentPublicNote"),
            root_cause_table: Some("Incident"),
        },
        StateTimelineRecordKind::Alert => StateChangeSideEffectModels {
            record_column: "alertId",
            internal_note_table: "AlertInternalNote",
            public_note_table: None,
            root_cause_table: Some("Alert"),
        },
        StateTimelineRecordKind::IncidentEpisode => StateChangeSideEffectModels {
            record_column: "incidentEpisodeId",
            internal_note_table: "IncidentEpisodeInternalNote",
            public_note_table: Some("IncidentEpisodePublicNote"),
            root_cause_table: Some("IncidentEpisode"),
        },
        StateTimelineRecordKind::AlertEpisode => StateChangeSideEffectModels {
            record_column: "alertEpisodeId",
            internal_note_table: "AlertEpisodeInternalNote",
            public_note_table: None,
            root_cause_table: Some("AlertEpisode"),
        },
        StateTimelineRecordKind::ScheduledMaintenance => StateChangeSideEffectModels {
            record_column: "scheduledMaintenanceId",
            internal_note_table: "ScheduledMaintenanceInternalNote",
            public_note_table: Some("ScheduledMaintenancePublicNote"),
            root_cause_table: None,
        },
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

/// Refuses a state change whose note or root cause the caller may not write according to the
/// schema's own model permissions (including table-wide block permissions), without hand-copied
/// permission lists (#21653). Hooks backed by PostgreSQL also enforce record-level label blocks,
/// label scopes, and owned scopes before writing the timeline row.
pub fn assert_side_effect_permissions(
    record_kind: StateTimelineRecordKind,
    project_id: &str,
    props: &InteractionProps,
    side_effects: &StateTransitionSideEffects,
) -> Result<(), DomainError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    let models = side_effect_models(record_kind);
    let held = RbacEngine::held_permissions_for(props, Some(project_id));
    let asked = [
        (
            side_effects.has_private_note(),
            Some(models.internal_note_table),
            DatabaseRequestType::Create,
            "You do not have permission to add an internal note with this state change.",
        ),
        (
            side_effects.public_note.is_some(),
            models.public_note_table,
            DatabaseRequestType::Create,
            "You do not have permission to add a public note with this state change.",
        ),
        (
            side_effects.written_root_cause.is_some(),
            models.root_cause_table,
            DatabaseRequestType::Update,
            "You do not have permission to update the root cause with this state change.",
        ),
    ];
    for (is_asked, table_name, op, refusal) in asked {
        let Some(table_name) = table_name.filter(|_| is_asked) else {
            continue;
        };
        let Some(table) = find_table(table_name) else {
            return Err(DomainError::NotAuthorized(refusal.to_string()));
        };
        let accepted = RbacEngine::table_permissions(table, op);
        if held.find_table_wide_block(accepted).is_some() || !held.is_granted_any(accepted, None) {
            return Err(DomainError::NotAuthorized(refusal.to_string()));
        }
    }
    Ok(())
}
