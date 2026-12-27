//! Forward-only state transition timeline engine (`StateMoveUtil`, `StateTimelineEngine`),
//! single-row & bulk/retention delete guards, private record privacy filter, and atomic
//! project numbering (`take_next_number`, `NumberPrefixUtil`).

#[cfg(any(test, feature = "testing"))]
use crate::record_locks::RecordLockGuard;
use crate::record_locks::RecordLocks;
use crate::state::{
    holds_any_of, holds_any_permission, DomainClock, DomainError, IncidentsStore, NumberKind,
    PrivacyScope, StateDefinition, StateTimelineRecordKind,
};
#[cfg(any(test, feature = "testing"))]
use crate::state::{is_resolved_among, EpisodeKind, StateTimelineRow};
#[cfg(any(test, feature = "testing"))]
use chrono::{DateTime, Utc};
use ou_db_pg::{InteractionProps, UserType};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::Arc;
#[cfg(any(test, feature = "testing"))]
use uuid::Uuid;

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
            None,
            None,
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
            None,
        ),
        StateTimelineRecordKind::ScheduledMaintenance => (
            None,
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

/// Result of atomically allocating a record number on a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AllocatedNumber {
    /// Allocated counter value.
    pub counter: i64,
    /// Prefix read from the project (if configured).
    pub prefix: Option<String>,
    /// Formatted string (e.g. `"INC-42"` or `"#42"`).
    pub number_with_prefix: String,
}

// ============================================================================
// StateTimelineEngine (Per-Record Lock, Chaining, Side-Effect Pre-Check)
// ============================================================================

/// Side effects requested alongside a state transition (permission-checked BEFORE locking).
///
/// Only an incident's root cause is written here. The notes are checked and not posted -
/// Node posts them as the state changes (`StateChangeNote`, `StateChangePublicNote`) - and an
/// alert's root cause, which Node writes too (`StateChangeRootCause`), is not written, as the
/// alert record here has no field for it. Both are left to be ported.
#[derive(Debug, Clone, Default)]
pub struct StateTransitionSideEffects {
    /// Optional internal/private note markdown to attach.
    pub private_note: Option<String>,
    /// Optional public note markdown to attach.
    pub public_note: Option<String>,
    /// Optional root cause to write (`writtenRootCause`).
    pub written_root_cause: Option<String>,
}

/// Request to transition a record to a new state on its timeline.
#[cfg(any(test, feature = "testing"))]
#[derive(Debug, Clone)]
pub struct StateTransitionRequest {
    /// Project UUID.
    pub project_id: String,
    /// Record kind (`Incident`, `Alert`, `IncidentEpisode`, `AlertEpisode`, `ScheduledMaintenance`).
    pub record_kind: StateTimelineRecordKind,
    /// Parent record UUID.
    pub record_id: String,
    /// Target state UUID.
    pub target_state_id: String,
    /// Effective timestamp (`None` uses engine clock `now`).
    pub starts_at: Option<DateTime<Utc>>,
    /// Server-internal flag: true ONLY for grouping rule auto-reopen within `reopenWindowMinutes`.
    pub is_grouping_rule_reopen: bool,
    /// Optional side effects permission-checked before lock acquisition.
    pub side_effects: StateTransitionSideEffects,
}

/// Concurrency-safe state timeline engine enforcing per-record serialization,
/// forward-only monotonicity, `endsAt` chaining, and safe deletion rules.
pub struct StateTimelineEngine {
    store: Arc<dyn IncidentsStore>,
    #[cfg(any(test, feature = "testing"))]
    clock: Arc<dyn DomainClock>,
    /// Each record's `StateChangeLock`, while it is held or waited for.
    locks: RecordLocks<(StateTimelineRecordKind, String)>,
}

impl fmt::Debug for StateTimelineEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StateTimelineEngine")
            .field("active_locks", &self.locks.len())
            .finish()
    }
}

impl StateTimelineEngine {
    /// Creates a new `StateTimelineEngine`.
    pub fn new(store: Arc<dyn IncidentsStore>, clock: Arc<dyn DomainClock>) -> Self {
        #[cfg(not(any(test, feature = "testing")))]
        let _ = clock;
        Self {
            store,
            #[cfg(any(test, feature = "testing"))]
            clock,
            locks: RecordLocks::new(),
        }
    }

    /// Waits for the record's `StateChangeLock`, held until the guard is dropped.
    #[cfg(any(test, feature = "testing"))]
    async fn record_lock(
        &self,
        kind: StateTimelineRecordKind,
        record_id: &str,
    ) -> RecordLockGuard<'_, (StateTimelineRecordKind, String)> {
        self.locks.lock((kind, record_id.to_lowercase())).await
    }

    /// Atomically allocates and formats the next project number for `kind`.
    pub async fn take_next_number(
        &self,
        project_id: &str,
        kind: NumberKind,
    ) -> Result<AllocatedNumber, DomainError> {
        let (counter, prefix) = self.store.take_next_number(project_id, kind).await?;
        // ProjectService.takeNextNumber: an empty prefix is no prefix.
        let prefix = prefix.filter(|p| !p.is_empty());
        let number_with_prefix = NumberPrefixUtil::format_number(prefix.as_deref(), counter);
        Ok(AllocatedNumber {
            counter,
            prefix,
            number_with_prefix,
        })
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
                side_effects.private_note.is_some(),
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

    /// Inserts a state transition row under per-record mutex lock with forward-only enforcement,
    /// `endsAt` chaining, and parent current-state update.
    #[cfg(any(test, feature = "testing"))]
    pub async fn transition_state(
        &self,
        req: StateTransitionRequest,
        props: &InteractionProps,
    ) -> Result<StateTimelineRow, DomainError> {
        // 1. Pre-lock side-effect permission check.
        Self::assert_side_effect_permissions(
            req.record_kind,
            &req.project_id,
            props,
            &req.side_effects,
        )?;

        // Security invariant: only server-root calls may set is_grouping_rule_reopen.
        let is_reopen = req.is_grouping_rule_reopen && props.is_root;

        // 2. Acquire per-record StateChangeLock.
        let _guard = self.record_lock(req.record_kind, &req.record_id).await;

        let states = self
            .store
            .list_states(&req.project_id, req.record_kind)
            .await?;
        let target_state = states
            .iter()
            .find(|s| s.id.eq_ignore_ascii_case(&req.target_state_id))
            .ok_or_else(|| {
                DomainError::BadData("Target state not found in project.".to_string())
            })?;

        let starts_at = req.starts_at.unwrap_or_else(|| self.clock.now());
        let existing = self
            .store
            .list_timeline_rows(req.record_kind, &req.record_id)
            .await?;

        // Find predecessor (latest row with starts_at <= new starts_at)
        // and successor (earliest row with starts_at > new starts_at).
        let predecessor = existing.iter().rfind(|r| r.starts_at <= starts_at).cloned();
        let successor = existing.iter().find(|r| r.starts_at > starts_at).cloned();

        let state_of = |row: &StateTimelineRow| StateMoveState::among(&states, &row.state_id);
        let from_state = predecessor.as_ref().map(state_of);
        let to_state = StateMoveState::from(target_state);
        let next_state = successor.as_ref().map(state_of);

        if let Some(refusal) = StateMoveUtil::get_move_refusal(
            req.record_kind,
            from_state.as_ref(),
            &to_state,
            next_state.as_ref(),
            is_reopen,
        ) {
            return Err(DomainError::BadData(refusal));
        }

        let had_predecessor = predecessor.is_some();

        // Chain predecessor's ends_at -> starts_at.
        if let Some(mut prev) = predecessor {
            prev.ends_at = Some(starts_at);
            self.store.save_timeline_row(prev).await?;
        }

        let new_row = StateTimelineRow {
            id: Uuid::now_v7().to_string(),
            project_id: req.project_id.to_lowercase(),
            record_kind: req.record_kind,
            record_id: req.record_id.to_lowercase(),
            state_id: target_state.id.clone(),
            state_name: target_state.name.clone(),
            is_created_state: target_state.is_created_state,
            is_resolved_state: target_state.is_resolved_state,
            starts_at,
            ends_at: successor.as_ref().map(|s| s.starts_at),
            deleted_at: None,
        };
        self.store.save_timeline_row(new_row.clone()).await?;

        // Update current state on parent if this row is the latest (no successor).
        if successor.is_none() {
            let resolved = is_resolved_among(&states, &target_state.id);
            let resolved_at = self
                .resolved_at_of(req.record_kind, &req.record_id, resolved, self.clock.now())
                .await?;
            self.store
                .set_record_current_state(
                    req.record_kind,
                    &req.record_id,
                    &target_state.id,
                    resolved_at,
                )
                .await?;
        }

        // Record state-change activity feed item for every non-initial transition (`#14421` F3).
        if had_predecessor {
            let feed_kind = match req.record_kind {
                StateTimelineRecordKind::Incident => "Incident",
                StateTimelineRecordKind::Alert => "Alert",
                StateTimelineRecordKind::IncidentEpisode => "IncidentEpisode",
                StateTimelineRecordKind::AlertEpisode => "AlertEpisode",
                StateTimelineRecordKind::ScheduledMaintenance => "ScheduledMaintenance",
            };
            crate::postmortem::create_state_change_feed_items(
                self.store.as_ref(),
                &req.project_id,
                feed_kind,
                vec![(
                    req.record_id.clone(),
                    target_state.name.clone(),
                    props.user_id.clone(),
                )],
                self.clock.now(),
            )
            .await?;
        }

        // Apply writtenRootCause side effect if requested on an incident.
        if req.record_kind == StateTimelineRecordKind::Incident {
            if let Some(rc) = req.side_effects.written_root_cause {
                if let Some(mut inc) = self.store.get_incident(&req.record_id).await? {
                    inc.root_cause = Some(rc);
                    self.store.upsert_incident(inc).await?;
                }
            }
        }

        Ok(new_row)
    }

    /// When a record whose latest row is in a `resolved` state was resolved
    /// (`IncidentEpisodeStateTimelineService`, `AlertEpisodeStateTimelineService`): an
    /// episode keeps the time it was resolved at while it moves on from one resolved
    /// state to another, and takes `at` when it had none; one not resolved has none.
    /// Incidents and alerts keep no such time here.
    #[cfg(any(test, feature = "testing"))]
    async fn resolved_at_of(
        &self,
        record_kind: StateTimelineRecordKind,
        record_id: &str,
        resolved: bool,
        at: DateTime<Utc>,
    ) -> Result<Option<DateTime<Utc>>, DomainError> {
        if !resolved {
            return Ok(None);
        }
        let episode = match record_kind {
            StateTimelineRecordKind::IncidentEpisode => {
                self.store
                    .get_episode(EpisodeKind::Incident, record_id)
                    .await?
            }
            StateTimelineRecordKind::AlertEpisode => {
                self.store
                    .get_episode(EpisodeKind::Alert, record_id)
                    .await?
            }
            _ => None,
        };
        Ok(Some(episode.and_then(|e| e.resolved_at).unwrap_or(at)))
    }
}
