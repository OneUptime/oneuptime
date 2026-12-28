//! Where a scheduled maintenance event is in its life, by the state it is in, and whether it
//! holds its monitors (`ScheduledMaintenanceStartUtil`,
//! `ScheduledMaintenanceStateTimelineService.isHoldingAfterTimeline`).
//!
//! A built-in state says by its flag. One of the project's own says by its place in the
//! project's list: an event in "Verifying", between Ongoing and Ended, is in progress; in
//! "Confirmed", before Ongoing, it has not started; in "Reviewing", after Ended, it is over.

use crate::rules::OrderedStateRow;
use uuid::Uuid;

/// A maintenance event's place in its life (`ScheduledMaintenancePhaseOfState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EventPhase {
    /// Scheduled, or in a state of the project's own placed before Ongoing.
    NotStarted,
    /// Ongoing, or in a state of the project's own between Ongoing and Ended.
    InProgress,
    /// Ended, Completed, or in a state of the project's own placed after Ended.
    Over,
}

impl EventPhase {
    /// What a built-in state says by its flag; none for one of the project's own, which only
    /// its place can tell.
    pub(crate) fn by_flags(state: &OrderedStateRow) -> Option<Self> {
        if state.is_ongoing {
            Some(Self::InProgress)
        } else if state.is_ended || state.is_resolved {
            Some(Self::Over)
        } else if state.is_scheduled {
            Some(Self::NotStarted)
        } else {
            None
        }
    }

    /// The phase an event in `state` is in, in a project whose states, top first, are
    /// `states`.
    pub(crate) fn of(states: &[OrderedStateRow], state: &OrderedStateRow) -> Self {
        let has_reached = |is_built_in: fn(&OrderedStateRow) -> bool| {
            states
                .iter()
                .find(|listed| is_built_in(listed))
                .is_some_and(|built_in| state.order >= built_in.order)
        };
        Self::by_flags(state).unwrap_or_else(|| {
            if has_reached(|listed| listed.is_resolved) || has_reached(|listed| listed.is_ended) {
                Self::Over
            } else if has_reached(|listed| listed.is_ongoing) {
                Self::InProgress
            } else {
                Self::NotStarted
            }
        })
    }
}

/// Whether an event that moved through the states of `timeline`, oldest first, holds its
/// monitors: it has moved into one where it is in progress, and not since into one where it
/// is over. A state where it has not started does neither.
pub(crate) fn is_holding_after(states: &[OrderedStateRow], timeline: &[Uuid]) -> bool {
    timeline
        .iter()
        .filter_map(|id| states.iter().find(|state| state.id == *id))
        .fold(false, |is_holding, state| {
            match EventPhase::of(states, state) {
                EventPhase::InProgress => true,
                EventPhase::Over => false,
                EventPhase::NotStarted => is_holding,
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DRAFT: u128 = 1;
    const SCHEDULED: u128 = 2;
    const CONFIRMED: u128 = 3;
    const ONGOING: u128 = 4;
    const VERIFYING: u128 = 5;
    const ENDED: u128 = 6;
    const REVIEWING: u128 = 7;
    const COMPLETED: u128 = 8;
    const ARCHIVED: u128 = 9;

    /// The built-in states with the project's own between them, in their order.
    fn states() -> Vec<OrderedStateRow> {
        [
            DRAFT, SCHEDULED, CONFIRMED, ONGOING, VERIFYING, ENDED, REVIEWING, COMPLETED, ARCHIVED,
        ]
        .into_iter()
        .zip(1..)
        .map(|(id, order)| OrderedStateRow {
            id: Uuid::from_u128(id),
            order,
            is_created: false,
            is_acknowledged: false,
            is_resolved: id == COMPLETED,
            is_scheduled: id == SCHEDULED,
            is_ongoing: id == ONGOING,
            is_ended: id == ENDED,
        })
        .collect()
    }

    /// A state of the project's own is read by its place, as Node reads it: between Ongoing
    /// and Ended an event is in progress, as a status page shows it.
    #[test]
    fn a_state_of_the_projects_own_says_by_its_place() {
        let states = states();
        let phases: Vec<EventPhase> = states
            .iter()
            .map(|state| EventPhase::of(&states, state))
            .collect();
        use EventPhase::{InProgress, NotStarted, Over};
        assert_eq!(
            phases,
            [NotStarted, NotStarted, NotStarted, InProgress, InProgress, Over, Over, Over, Over]
        );
        let own: Vec<bool> = states
            .iter()
            .map(|state| EventPhase::by_flags(state).is_none())
            .collect();
        assert_eq!(
            own,
            [true, false, true, false, true, false, true, false, true]
        );
    }

    /// Whether an event holds its monitors is what its moves left behind, not its state alone:
    /// one moved from Ongoing to "Verifying" does, one moved there and on to "Reviewing" let go
    /// of them, and one that went there straight from Scheduled never held any.
    #[test]
    fn an_event_holds_its_monitors_from_its_start_to_its_end() {
        let states = states();
        let is_holding = |timeline: &[u128]| {
            let timeline: Vec<Uuid> = timeline.iter().copied().map(Uuid::from_u128).collect();
            is_holding_after(&states, &timeline)
        };
        assert!(!is_holding(&[SCHEDULED]));
        assert!(!is_holding(&[SCHEDULED, CONFIRMED]));
        assert!(is_holding(&[SCHEDULED, ONGOING]));
        assert!(is_holding(&[SCHEDULED, VERIFYING]));
        assert!(is_holding(&[SCHEDULED, ONGOING, VERIFYING]));
        assert!(!is_holding(&[SCHEDULED, ONGOING, VERIFYING, REVIEWING]));
        assert!(!is_holding(&[SCHEDULED, REVIEWING]));
        // A state deleted since says nothing.
        assert!(is_holding(&[SCHEDULED, ONGOING, 99]));
    }
}
